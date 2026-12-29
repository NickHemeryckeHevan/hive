//! The questions of a form, as people type them, and checking what comes in.

use std::collections::HashSet;

use chrono::NaiveDate;
use hive_core::schema::{Problems, is_email};
use serde::Serialize;
use serde_json::Value;

const MOST_QUESTIONS: usize = 50;
const MOST_CHOICES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Text,
    Long,
    Email,
    Phone,
    Number,
    Date,
    Choice,
    Several,
    Yes,
}

const KINDS: &[(&str, Kind)] = &[
    ("text", Kind::Text),
    ("long", Kind::Long),
    ("email", Kind::Email),
    ("phone", Kind::Phone),
    ("number", Kind::Number),
    ("date", Kind::Date),
    ("choice", Kind::Choice),
    ("several", Kind::Several),
    ("yes", Kind::Yes),
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Question {
    /// What its answer is called when it is sent: `your-name`.
    pub name: String,
    pub label: String,
    pub kind: Kind,
    pub optional: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

/// `Your name` becomes `your-name`.
fn name_of(label: &str) -> String {
    let letters = label.to_lowercase();
    let words = letters.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Whether what stands between brackets says how to answer: `email, optional`.
fn kind_in(words: &str) -> Option<(Kind, bool)> {
    let (mut kind, mut optional) = (None, false);
    for word in words.split(',').map(|word| word.trim().to_lowercase()) {
        match KINDS.iter().find(|(name, _)| *name == word) {
            Some((_, found)) if kind.is_none() => kind = Some(*found),
            None if word == "optional" => optional = true,
            _ => return None,
        }
    }
    Some((kind.unwrap_or(Kind::Text), optional))
}

fn read_line(line: &str) -> Result<Question, String> {
    // The last brackets that say how to answer; others belong to the question.
    let mut found = None;
    for (open, _) in line.match_indices('(') {
        let Some(length) = line[open..].find(')') else {
            continue;
        };
        let after = line[open + length + 1..].trim_start();
        if !after.is_empty() && !after.starts_with(':') {
            continue;
        }
        if let Some((kind, optional)) = kind_in(&line[open + 1..open + length]) {
            let choices = after.strip_prefix(':').unwrap_or_default();
            found = Some((line[..open].trim(), kind, optional, choices));
        }
    }
    let (label, kind, optional, choices) = found.unwrap_or((line, Kind::Text, false, ""));
    let name = name_of(label);
    if name.is_empty() {
        return Err("the question is missing".to_string());
    }
    let choices: Vec<String> = choices
        .split(',')
        .map(|choice| choice.trim().to_string())
        .filter(|choice| !choice.is_empty())
        .collect();
    match kind {
        Kind::Choice | Kind::Several => {
            if choices.len() < 2 || choices.len() > MOST_CHOICES {
                return Err("write the choices behind it, as in (choice): Order, Other".to_string());
            }
            if choices.iter().collect::<HashSet<_>>().len() != choices.len() {
                return Err("a choice is there twice".to_string());
            }
        }
        _ if !choices.is_empty() => {
            return Err("only (choice) and (several) have choices behind them".to_string());
        }
        _ => {}
    }
    Ok(Question {
        name,
        label: label.to_string(),
        kind,
        optional,
        choices,
    })
}

pub(crate) fn read(text: &str) -> Result<Vec<Question>, String> {
    let mut all: Vec<Question> = Vec::new();
    for (at, line) in text.lines().enumerate() {
        let (line, at) = (line.trim(), at + 1);
        if line.is_empty() {
            continue;
        }
        let question = read_line(line).map_err(|why| format!("Line {at}: {why}."))?;
        if all.iter().any(|other| other.name == question.name) {
            return Err(format!("Line {at}: that question is there twice."));
        }
        all.push(question);
    }
    match all.len() {
        0 => Err("Write at least one question.".to_string()),
        1..=MOST_QUESTIONS => Ok(all),
        _ => Err(format!("A form has at most {MOST_QUESTIONS} questions.")),
    }
}

/// An answer that was checked, with its question.
pub(crate) type Answer = (String, String);

pub(crate) struct Taken {
    pub answers: Vec<Answer>,
    /// Every email address someone filled in, to find them again.
    pub emails: Vec<String>,
}

/// Check what was sent. Problems are told by the name of the question.
pub(crate) fn take(questions: &[Question], sent: &Value) -> Result<Taken, hive_core::HttpError> {
    let mut problems = Problems::default();
    let (mut answers, mut emails) = (Vec::new(), Vec::new());
    for question in questions {
        let value = &sent[question.name.as_str()];
        match read_answer(question, value) {
            Err(why) => problems.field(&question.name, |p| p.add(why)),
            Ok(text) if text.is_empty() => {
                if !question.optional {
                    let why = match question.kind {
                        Kind::Yes => "must be ticked",
                        Kind::Choice | Kind::Several => "needs a choice",
                        _ => "is required",
                    };
                    problems.field(&question.name, |p| p.add(why));
                }
            }
            Ok(text) => {
                if question.kind == Kind::Email {
                    emails.push(text.to_lowercase());
                }
                answers.push((question.label.clone(), text));
            }
        }
    }
    problems.into_result()?;
    if answers.is_empty() {
        return Err(hive_core::abort(422, "Fill in something first."));
    }
    Ok(Taken { answers, emails })
}

fn read_answer(question: &Question, value: &Value) -> Result<String, String> {
    let text = match value {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.to_string(),
        Value::Bool(true) => "yes".to_string(),
        Value::Null | Value::Bool(false) => String::new(),
        Value::Array(_) if question.kind == Kind::Several => String::new(),
        _ => return Err("is not an answer".to_string()),
    };
    let most = if question.kind == Kind::Long {
        5_000
    } else {
        300
    };
    if text.chars().count() > most {
        return Err(format!("is too long: at most {most} letters"));
    }
    let is_odd = |c: char| c.is_control() && !(question.kind == Kind::Long && "\r\n\t".contains(c));
    if text.contains(is_odd) {
        return Err("has a letter that can't be used".to_string());
    }
    if question.kind == Kind::Several {
        let one = [value.clone()];
        let sent = value.as_array().map_or(one.as_slice(), Vec::as_slice);
        let sent: Vec<&str> = sent.iter().filter_map(Value::as_str).collect();
        let known = |choice: &&str| question.choices.iter().any(|c| c == choice);
        if !sent.iter().filter(|choice| !choice.is_empty()).all(known) {
            return Err("is not one of the choices".to_string());
        }
        let chosen = question
            .choices
            .iter()
            .filter(|c| sent.contains(&c.as_str()));
        return Ok(chosen.cloned().collect::<Vec<_>>().join(", "));
    }
    if text.is_empty() {
        return Ok(text);
    }
    match question.kind {
        Kind::Email if !is_email(&text) => Err("is not a valid email address".to_string()),
        Kind::Phone => {
            let digits = text.chars().filter(char::is_ascii_digit).count();
            let fits = |c: char| c.is_ascii_digit() || " +-/().".contains(c);
            match (6..=15).contains(&digits) && text.chars().all(fits) {
                true => Ok(text),
                false => Err("is not a phone number".to_string()),
            }
        }
        Kind::Number => {
            let number = text.replace(',', ".").parse::<f64>().ok();
            match number.filter(|number| number.is_finite()) {
                Some(number) => Ok(number.to_string()),
                None => Err("is not a number".to_string()),
            }
        }
        Kind::Date => match text.parse::<NaiveDate>() {
            Ok(day) => Ok(day.to_string()),
            Err(_) => Err("is not a day, such as 2026-12-29".to_string()),
        },
        Kind::Choice if !question.choices.contains(&text) => {
            Err("is not one of the choices".to_string())
        }
        Kind::Yes => match ["yes", "true", "on", "1"].contains(&text.as_str()) {
            true => Ok("yes".to_string()),
            false => Err("must be ticked or not".to_string()),
        },
        _ => Ok(text),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const FORM: &str = "Your name\nEmail (email)\n\nWhere do you live (or work)?\n\
        Phone (phone, optional)\nWhat is it about? (choice): Order, Something else\n\
        Colours (several, optional): Red, Blue, Green\nHow many (number, optional)\n\
        When (date, optional)\nMessage (long, optional)\nI agree to the privacy statement (yes)";

    #[test]
    fn typed_questions() {
        let all = read(FORM).unwrap();
        assert_eq!(all.len(), 10);
        assert_eq!(all[2].label, "Where do you live (or work)?");
        assert_eq!(
            (all[2].kind, all[2].name.as_str()),
            (Kind::Text, "where-do-you-live-or-work")
        );
        assert_eq!((all[3].kind, all[3].optional), (Kind::Phone, true));
        assert_eq!(all[4].label, "What is it about?");
        assert_eq!(all[4].choices, ["Order", "Something else"]);
        for (text, why) in [
            ("", "at least one"),
            ("Name\nname!", "Line 2: that question is there twice"),
            ("Topic (choice)", "Line 1: write the choices"),
            ("Topic (choice): A, A", "twice"),
            ("Name (text): A, B", "only (choice)"),
            ("(email)", "the question is missing"),
        ] {
            let said = read(text).unwrap_err();
            assert!(said.contains(why), "{text}: {said}");
        }
    }

    #[test]
    fn answers() {
        let all = read(FORM).unwrap();
        let good = json!({ "your-name": " Rosa ", "email": "Rosa@A.example",
            "where-do-you-live-or-work": "Here", "what-is-it-about": "Order",
            "colours": ["Green", "Red"], "how-many": "2,5", "i-agree-to-the-privacy-statement": true,
            "not-a-question": "x" });
        let taken = take(&all, &good).unwrap();
        let of = |label: &str| {
            let found = taken.answers.iter().find(|(l, _)| l == label);
            found.map(|(_, answer)| answer.as_str())
        };
        assert_eq!(of("Your name"), Some("Rosa"));
        assert_eq!(of("Colours"), Some("Red, Green"));
        assert_eq!(of("How many"), Some("2.5"));
        assert_eq!(of("When"), None);
        assert_eq!(taken.answers.len(), 7);
        assert_eq!(taken.emails, ["rosa@a.example"]);

        for (name, value) in [
            ("email", json!("rosa")),
            ("email", json!({ "a": 1 })),
            ("your-name", json!("a\nb")),
            ("your-name", json!("a".repeat(301))),
            ("what-is-it-about", json!("Else")),
            ("colours", json!(["Red", "Black"])),
            ("how-many", json!("NaN")),
            ("when", json!("2026-02-30")),
            ("phone", json!("call me")),
            ("i-agree-to-the-privacy-statement", json!(false)),
        ] {
            let mut sent = good.clone();
            sent[name] = value;
            let why = take(&all, &sent).err().unwrap();
            assert_eq!(why.fields().len(), 1, "{name}");
            assert_eq!(why.fields()[0].0, name);
        }
    }
}
