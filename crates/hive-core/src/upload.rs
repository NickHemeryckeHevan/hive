//! File uploads: `multipart/form-data` bodies.

use std::convert::Infallible;
use std::path::Path;

use bytes::Bytes;
use http::header;
use serde::de::DeserializeOwned;
use tokio::io::AsyncWriteExt;

use crate::error::{HttpError, abort};
use crate::extract::{BoxFuture, FromRequest};
use crate::request::Request;

/// One uploaded file. It is held in memory, so `MAX_CONTENT_LENGTH` (16 MiB by default) limits
/// how much one request can send.
#[derive(Debug, Clone)]
pub struct UploadedFile {
    /// Name of the form field.
    pub field: String,
    /// The name the visitor's computer gave it. Never use it as a path: see
    /// [`safe_name`](Self::safe_name).
    pub filename: String,
    /// What the browser says it is; not checked.
    pub content_type: Option<String>,
    data: Bytes,
}

impl UploadedFile {
    pub fn bytes(&self) -> &Bytes {
        &self.data
    }

    /// Size in bytes.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The file name without folders or odd characters, like Werkzeug's `secure_filename`.
    pub fn safe_name(&self) -> String {
        safe_filename(&self.filename)
    }

    /// Write the file to exactly this path, replacing what is there.
    pub async fn save(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        tokio::fs::write(path, &self.data).await
    }

    /// Put the file in a folder (made if needed) under its safe name and return that name.
    /// Never replaces a file: a second `photo.jpg` becomes `photo-1.jpg`.
    pub async fn save_in(&self, folder: impl AsRef<Path>) -> std::io::Result<String> {
        let folder = folder.as_ref();
        tokio::fs::create_dir_all(folder).await?;
        let name = self.safe_name();
        let (stem, ext) = split_ext(&name);
        for n in 0.. {
            let candidate = match n {
                0 => name.clone(),
                _ => format!("{stem}-{n}{ext}"),
            };
            let path = folder.join(&candidate);
            let file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .await;
            let mut file = match file {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let written = match file.write_all(&self.data).await {
                Ok(()) => file.flush().await,
                Err(e) => Err(e),
            };
            if let Err(e) = written {
                let _ = tokio::fs::remove_file(&path).await; // don't leave half a file
                return Err(e);
            }
            return Ok(candidate);
        }
        unreachable!("the loop only ends by returning")
    }
}

/// The files and text fields of an upload form, like Flask's `request.files`:
///
/// ```ignore
/// #[post("/photos")]
/// async fn upload(files: Files) -> Reply {
///     let photo = files.get("photo").or_abort(400, "Pick a photo")?;
///     let name = photo.save_in("uploads").await?;
///     (json!({ "saved": name }), 201)
/// }
/// ```
#[derive(Debug, Clone, Default)]
pub struct Files {
    fields: Vec<(String, String)>,
    files: Vec<UploadedFile>,
}

impl Files {
    /// The (first) file of a field; `None` if the visitor chose none.
    pub fn get(&self, field: &str) -> Option<&UploadedFile> {
        self.files.iter().find(|f| f.field == field)
    }

    /// All files of a field (`<input type="file" multiple>`).
    pub fn all<'a>(&'a self, field: &'a str) -> impl Iterator<Item = &'a UploadedFile> {
        self.files.iter().filter(move |f| f.field == field)
    }

    pub fn iter(&self) -> impl Iterator<Item = &UploadedFile> {
        self.files.iter()
    }

    /// A text field sent along with the files.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The text fields as your own struct, like `Form<T>`.
    pub fn form<T: DeserializeOwned>(&self) -> Result<T, HttpError> {
        let invalid = |e: String| HttpError::bad_request(format!("invalid form body: {e}"));
        let encoded =
            serde_urlencoded::to_string(&self.fields).map_err(|e| invalid(e.to_string()))?;
        serde_urlencoded::from_str(&encoded).map_err(|e| invalid(e.to_string()))
    }
}

impl FromRequest for Files {
    fn from_request(req: Request) -> BoxFuture<'static, Result<Self, HttpError>> {
        Box::pin(async move {
            let boundary = req
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|ct| multer::parse_boundary(ct).ok())
                .ok_or_else(|| {
                    HttpError::unsupported_media_type(
                        "expected an upload: the form needs enctype=\"multipart/form-data\"",
                    )
                })?;
            let body = req.into_bytes().await?;
            let stream = futures_util::stream::once(async move { Ok::<_, Infallible>(body) });
            let mut parts = multer::Multipart::new(stream, boundary);

            let broken = |e: multer::Error| abort(400, format!("invalid upload: {e}"));
            let mut out = Files::default();
            while let Some(part) = parts.next_field().await.map_err(broken)? {
                let name = part.name().unwrap_or_default().to_string();
                match part.file_name().map(str::to_string) {
                    Some(filename) => {
                        let content_type = part.content_type().map(|m| m.to_string());
                        let data = part.bytes().await.map_err(broken)?;
                        // A file input left empty still sends a nameless, empty file.
                        if !(filename.is_empty() && data.is_empty()) {
                            out.files.push(UploadedFile {
                                field: name,
                                filename,
                                content_type,
                                data,
                            });
                        }
                    }
                    None => out.fields.push((name, part.text().await.map_err(broken)?)),
                }
            }
            Ok(out)
        })
    }
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

fn safe_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base
        .chars()
        .filter_map(|c| match c {
            c if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') => Some(c),
            c if c.is_whitespace() => Some('_'),
            _ => None,
        })
        .collect();
    let cleaned = cleaned.trim_matches(['.', '_']);
    if cleaned.is_empty() {
        return "file".to_string();
    }
    // File systems stop at 255 bytes; leave room for the "-1" of `save_in`.
    let (stem, ext) = split_ext(cleaned);
    let cut = |text: &str, max: usize| {
        let mut end = max.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].to_string()
    };
    cut(stem, 200) + &cut(ext, 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names() {
        assert_eq!(safe_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            safe_filename("C:\\Users\\me\\My photo (1).JPG"),
            "My_photo_1.JPG"
        );
        assert_eq!(safe_filename(".."), "file");
        assert_eq!(safe_filename(".htaccess"), "htaccess");
        assert_eq!(safe_filename("café.png"), "café.png");
        assert!(safe_filename(&"é".repeat(400)).len() <= 220);
    }
}
