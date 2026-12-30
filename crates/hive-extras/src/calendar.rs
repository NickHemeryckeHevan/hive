//! What is planned: events that people write in the panel.

use std::fmt::Write;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Months, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use hive_admin::{
    Admin, AdminStore, ComesBack, Ctx, Plugin, PluginInfo, Route, Setting, Settings, Wrong,
};
use hive_core::{
    HttpError, IntoResponse, OrAbort, Reply, Request, Response, abort, header, json, request,
};
use hive_db::{Db, params};
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

use crate::util::{file, is_path, now};

const NEVER: &str = "never";
const WEEK: &str = "every week";
const TWO_WEEKS: &str = "every 2 weeks";
const MONTH: &str = "every month";
/// The longest period someone can ask for, in days.
const MOST_DAYS: i64 = 400;
/// An event is found if it started at most so many days earlier.
const LONGEST: u64 = 60;
const MINUTES: &str = "%Y-%m-%dT%H:%M";

/// Events that people write in the panel, for a list or a month on any page.
///
/// ```ignore
/// let admin = Calendar::new(db.clone()).panel(Admin::new());
/// ```
///
/// On a page: `<script type="module" src="/_p/calendar/calendar.js"></script>` and
/// `<div data-hive-calendar></div>`.
pub struct Calendar(Store);

struct Store {
    db: Db,
    made: OnceCell<()>,
}

/// One thing that is planned.
#[derive(Debug, Clone, Serialize, Deserialize, hive_macros::AdminModel)]
#[admin(name = "Event", icon = "calendar", group = "Site")]
#[serde(default)]
struct Item {
    id: i64,
    title: String,
    #[admin(datetime)]
    starts: String,
    #[admin(datetime)]
    ends: Option<String>,
    #[admin(optional)]
    place: String,
    #[admin(long, optional)]
    about: String,
    #[admin(optional, help = "Where people read more: /a-page or https://…")]
    link: String,
    #[admin(
        choices("never", "every week", "every 2 weeks", "every month"),
        label = "Comes back"
    )]
    repeats: String,
    #[admin(date, label = "Until", help = "The last day that it can come back.")]
    until: Option<String>,
    #[admin(label = "On the site")]
    shown: bool,
}

impl Default for Item {
    fn default() -> Self {
        Self {
            id: 0,
            title: String::new(),
            starts: String::new(),
            ends: None,
            place: String::new(),
            about: String::new(),
            link: String::new(),
            repeats: NEVER.to_string(),
            until: None,
            shown: true,
        }
    }
}

/// For a new one: the database gives the id.
#[derive(Serialize)]
struct New<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
    title: &'a str,
    starts: &'a str,
    ends: &'a Option<String>,
    place: &'a str,
    about: &'a str,
    link: &'a str,
    repeats: &'a str,
    until: &'a Option<String>,
    shown: bool,
}

fn time(text: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(text.get(..16)?, MINUTES).ok()
}

fn day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

impl Item {
    fn checked(mut self) -> Result<Self, HttpError> {
        let filled = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
        (self.ends, self.until) = (filled(self.ends), filled(self.until));
        self.title = self.title.trim().to_string();
        if self.title.is_empty() {
            return Err(abort(400, "Give the event a title."));
        }
        let starts = time(&self.starts).or_abort(400, "Choose the day and time it starts.")?;
        if let Some(ends) = &self.ends {
            let ends = time(ends).or_abort(400, "The end is not a day and time.")?;
            if ends < starts {
                return Err(abort(400, "It ends before it starts."));
            }
            if ends > starts + Days::new(LONGEST) {
                return Err(abort(400, "An event takes 60 days at most."));
            }
        }
        let link = self.link.trim();
        if !link.is_empty() && !is_path(link) && !link.starts_with("https://") {
            return Err(abort(400, "The link starts with / or https://."));
        }
        self.link = link.to_string();
        if self.repeats != NEVER {
            let until = self.until.as_deref().and_then(day);
            let until = until.or_abort(400, "Until when does it come back?")?;
            if until < starts.date() {
                return Err(abort(400, "The last day is before the first one."));
            }
        }
        Ok(self)
    }

    fn row(&self, id: Option<i64>) -> New<'_> {
        New {
            id,
            title: &self.title,
            starts: &self.starts,
            ends: &self.ends,
            place: &self.place,
            about: &self.about,
            link: &self.link,
            repeats: &self.repeats,
            until: &self.until,
            shown: self.shown,
        }
    }

    /// Each time it happens and isn't over at `from`, with when that ends; not after `to`.
    fn times(
        &self,
        from: NaiveDateTime,
        to: NaiveDateTime,
    ) -> Vec<(NaiveDateTime, Option<NaiveDateTime>)> {
        let Some(first) = time(&self.starts) else {
            return Vec::new();
        };
        let takes = self.ends.as_deref().and_then(time).map(|ends| ends - first);
        let until = self.until.as_deref().and_then(day);
        let next = |at: u32| -> Option<NaiveDateTime> {
            match self.repeats.as_str() {
                WEEK => first.checked_add_days(Days::new(7 * u64::from(at))),
                TWO_WEEKS => first.checked_add_days(Days::new(14 * u64::from(at))),
                MONTH => first.checked_add_months(Months::new(at)),
                _ => (at == 0).then_some(first),
            }
        };
        let all = (0..5000).map_while(next);
        let all = all.take_while(|at| {
            *at <= to && (self.repeats == NEVER || until.is_none_or(|last| at.date() <= last))
        });
        // There is no 31st in every month; that month is skipped.
        let all = all.filter(|at| self.repeats != MONTH || at.day() == first.day());
        let all = all.map(|at| (at, takes.map(|takes| at + takes)));
        all.filter(|(at, ends)| ends.unwrap_or(*at) >= from)
            .collect()
    }
}

impl Store {
    async fn db(&self) -> Result<&Db, HttpError> {
        let id = match self.db.is_postgres() {
            true => "BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
            false => "INTEGER PRIMARY KEY AUTOINCREMENT",
        };
        let sql = format!(
            "CREATE TABLE IF NOT EXISTS calendar_events (id {id}, title TEXT NOT NULL, \
             starts TEXT NOT NULL, ends TEXT, place TEXT NOT NULL, about TEXT NOT NULL, \
             link TEXT NOT NULL, repeats TEXT NOT NULL, until TEXT, shown BOOLEAN NOT NULL)"
        );
        let make = || async {
            // Two servers that start together can both try to make it.
            if let Err(first) = self.db.run(&sql, params![]).await {
                tokio::time::sleep(Duration::from_millis(200)).await;
                self.db.run(&sql, params![]).await.map_err(|_| first)?;
            }
            Ok::<_, HttpError>(())
        };
        self.made.get_or_try_init(make).await?;
        Ok(&self.db)
    }

    async fn items(&self) -> Result<Vec<Item>, HttpError> {
        let sql = "SELECT * FROM calendar_events ORDER BY starts DESC, id DESC";
        Ok(self.db().await?.all(sql, params![]).await?)
    }

    /// Everything on the site in this period, in order.
    async fn planned(
        &self,
        from: NaiveDateTime,
        to: NaiveDateTime,
    ) -> Result<Vec<Time>, HttpError> {
        // Only those that can be in it: texts like these sort as dates do.
        let sql = "SELECT * FROM calendar_events WHERE shown = $1 AND starts <= $2 \
                   AND (starts >= $3 OR (repeats <> 'never' AND until >= $3))";
        let earliest = from - Days::new(LONGEST);
        let earliest = earliest.format("%Y-%m-%d").to_string();
        let values = params![true, to.format(MINUTES).to_string(), earliest];
        let items: Vec<Item> = self.db().await?.all(sql, values).await?;
        let mut all: Vec<Time> = items
            .into_iter()
            .map(Arc::new)
            .flat_map(|item| {
                let times = item.times(from, to).into_iter();
                times.map(move |(starts, ends)| Time {
                    item: Arc::clone(&item),
                    starts,
                    ends,
                })
            })
            .collect();
        all.sort_by_key(|time| (time.starts, time.item.id));
        Ok(all)
    }
}

/// One time that something happens.
struct Time {
    item: Arc<Item>,
    starts: NaiveDateTime,
    ends: Option<NaiveDateTime>,
}

impl Calendar {
    /// It makes its own table, `calendar_events`, next to yours.
    pub fn new(db: Db) -> Self {
        Self(Store {
            db,
            made: OnceCell::new(),
        })
    }

    /// Put the events in the panel. It is a plugin: people switch it on there.
    pub fn panel(self, admin: Admin) -> Admin {
        let all = Arc::new(self.0);
        admin
            .model::<Item>(Shelf(Arc::clone(&all)))
            .plugin(CalendarPlugin(all))
    }
}

struct Shelf(Arc<Store>);

impl AdminStore<Item> for Shelf {
    async fn all(&self) -> Result<Vec<Item>, HttpError> {
        self.0.items().await
    }

    async fn get(&self, id: &str) -> Result<Option<Item>, HttpError> {
        let id = id.parse::<i64>().unwrap_or(-1); // nothing has this id
        let sql = "SELECT * FROM calendar_events WHERE id = $1";
        Ok(self.0.db().await?.one(sql, params![id]).await?)
    }

    async fn create(&self, item: Item) -> Result<(), HttpError> {
        self.add(item).await.map(drop)
    }

    async fn add(&self, item: Item) -> Result<Option<String>, HttpError> {
        let item = item.checked()?;
        let db = self.0.db().await?;
        let new: Item = db.insert("calendar_events", &item.row(None)).await?;
        Ok(Some(new.id.to_string()))
    }

    async fn update(&self, id: &str, item: Item) -> Result<(), HttpError> {
        let (id, item) = (id.parse::<i64>().ok().or_404()?, item.checked()?);
        let db = self.0.db().await?;
        let row: Option<Item> = db.update("calendar_events", id, &item.row(None)).await?;
        row.or_404().map(drop)
    }

    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        let id = id.parse::<i64>().ok().or_404()?;
        let sql = "DELETE FROM calendar_events WHERE id = $1";
        self.0.db().await?.run(sql, params![id]).await?;
        Ok(())
    }

    fn comes_back(&self) -> ComesBack {
        ComesBack::Same
    }

    async fn put_back(&self, item: Item) -> Result<(), HttpError> {
        let db = self.0.db().await?;
        match db
            .insert::<Item>("calendar_events", &item.row(Some(item.id)))
            .await
        {
            Err(why) if why.is_duplicate() => Err(abort(400, "This event is here already.")),
            other => Ok(other.map(drop)?),
        }
    }
}

struct CalendarPlugin(Arc<Store>);

fn zone(settings: &Settings) -> Tz {
    settings.get("zone").trim().parse().unwrap_or(Tz::UTC)
}

/// The moment in UTC. When the clock goes back an hour comes twice, and the first one is meant; when
/// it goes forward one is missing.
fn in_utc(zone: Tz, local: NaiveDateTime) -> DateTime<Utc> {
    let found = zone.from_local_datetime(&local).earliest();
    let found = found.or_else(|| {
        let later = local + chrono::Duration::hours(1);
        zone.from_local_datetime(&later).earliest()
    });
    found.map_or_else(|| local.and_utc(), |at| at.to_utc())
}

/// A text as it has to be in an `.ics` file, in lines of at most 75 bytes.
fn line(ics: &mut String, name: &str, value: &str) {
    let value = value.replace('\\', "\\\\").replace(';', "\\;");
    let value = value.replace(',', "\\,").replace('\n', "\\n");
    let mut size = 0;
    for c in format!("{name}:{value}").chars().filter(|c| *c != '\r') {
        if size + c.len_utf8() > 73 {
            ics.push_str("\r\n ");
            size = 1;
        }
        ics.push(c);
        size += c.len_utf8();
    }
    ics.push_str("\r\n");
}

/// For the calendar on someone's phone or computer.
fn ics(all: &[Time], zone: Tz, host: &str, name: &str) -> String {
    let mut ics =
        String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Hive//Calendar//EN\r\n");
    line(&mut ics, "X-WR-CALNAME", name);
    let stamp = |at: DateTime<Utc>| at.format("%Y%m%dT%H%M%SZ").to_string();
    let made = stamp(DateTime::from_timestamp(now(), 0).unwrap_or_default());
    for Time { item, starts, ends } in all {
        ics.push_str("BEGIN:VEVENT\r\n");
        let day = starts.format("%Y%m%d");
        line(&mut ics, "UID", &format!("{}-{day}@{host}", item.id));
        let _ = write!(
            ics,
            "DTSTAMP:{made}\r\nDTSTART:{}\r\n",
            stamp(in_utc(zone, *starts))
        );
        if let Some(ends) = ends {
            let _ = write!(ics, "DTEND:{}\r\n", stamp(in_utc(zone, *ends)));
        }
        line(&mut ics, "SUMMARY", &item.title);
        for (name, text) in [("LOCATION", &item.place), ("DESCRIPTION", &item.about)] {
            if !text.is_empty() {
                line(&mut ics, name, text);
            }
        }
        if item.link.starts_with("https://") {
            // This one is an address and no text.
            let _ = write!(ics, "URL:{}\r\n", item.link.replace(['\r', '\n'], ""));
        }
        ics.push_str("END:VEVENT\r\n");
    }
    ics.push_str("END:VCALENDAR\r\n");
    ics
}

/// What the script says itself, with what it says if nobody changes that.
const TEXTS: &[(&str, &str, &str)] = &[
    ("name", "Name of the calendar", "Calendar"),
    ("empty", "When nothing is planned", "Nothing planned."),
    ("previous", "Button to go back", "Previous month"),
    ("next", "Button to go on", "Next month"),
    (
        "subscribe",
        "Link to follow it",
        "Put this in my own calendar",
    ),
];

impl Plugin for CalendarPlugin {
    fn info(&self) -> PluginInfo {
        let mut info = PluginInfo::new("calendar", "Calendar")
            .about("Shows what is planned, on any page and in people's own calendar.")
            .group("Site")
            .icon("calendar")
            .setting(
                Setting::text("zone", "Time zone")
                    .default("Europe/Brussels")
                    .required()
                    .help("Such as Europe/Brussels or America/New_York."),
            );
        for (key, label, text) in TEXTS {
            info = info.setting(Setting::text(*key, *label).default(*text).required());
        }
        info
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        match settings.get("zone").trim().parse::<Tz>() {
            Ok(_) => Ok(()),
            Err(_) => Err(Wrong::at("zone", "Write it like Europe/Brussels.")),
        }
    }

    fn routes(&self) -> Vec<Route> {
        vec![
            Route::get("events.json").per_minute(120),
            Route::get("calendar.ics").per_minute(30),
            Route::get("calendar.js").per_minute(300),
            Route::get("calendar.css").per_minute(300),
        ]
    }

    async fn on_route(&self, ctx: &Ctx, path: &str, _req: Request) -> Reply {
        let zone = zone(ctx);
        let today = DateTime::from_timestamp(now(), 0).unwrap_or_default();
        let today = today.with_timezone(&zone).naive_local();
        let midnight = |day: NaiveDate| day.and_time(chrono::NaiveTime::MIN);
        match path {
            "calendar.js" => Ok(file(include_str!("../web/calendar.js"), "text/javascript")),
            "calendar.css" => Ok(file(include_str!("../web/calendar.css"), "text/css")),
            "calendar.ics" => {
                // Also what is just over, or it would disappear from people's calendars.
                let from = today - Days::new(LONGEST);
                let all = self
                    .0
                    .planned(from, today + Days::new(MOST_DAYS as u64))
                    .await?;
                let host = request().host().unwrap_or("hive").to_string();
                let text = ics(&all, zone, &host, ctx.get("name"));
                Ok(Response::new(text)
                    .header(header::CONTENT_TYPE, "text/calendar; charset=utf-8")
                    .header(header::CACHE_CONTROL, "max-age=900"))
            }
            _ => {
                let asked = |name| match request().arg(name) {
                    Some(text) => day(&text).or_abort(400, "Write a day like 2026-12-30."),
                    None => Ok(NaiveDate::MIN),
                };
                let (from, to) = (asked("from")?, asked("to")?);
                let from = if from == NaiveDate::MIN {
                    today
                } else {
                    midnight(from)
                };
                let to = match to == NaiveDate::MIN {
                    true => from + Days::new(365),
                    false => {
                        midnight(to) + chrono::Duration::hours(24) - chrono::Duration::minutes(1)
                    }
                };
                if (to - from).num_days() > MOST_DAYS || to < from {
                    return Err(abort(400, format!("Ask for at most {MOST_DAYS} days.")));
                }
                let all = self.0.planned(from, to).await?;
                let events = all.iter().map(|time| {
                    let show = |at: &NaiveDateTime| at.format(MINUTES).to_string();
                    let Time { item, starts, ends } = time;
                    json!({ "id": item.id, "title": item.title, "starts": show(starts),
                            "ends": ends.as_ref().map(show), "place": item.place, "about": item.about,
                            "link": item.link })
                });
                let events: Vec<_> = events.collect();
                let texts = TEXTS.iter().map(|(key, _, _)| (*key, ctx.get(key)));
                let texts: std::collections::BTreeMap<_, _> = texts.collect();
                let answer = json!({ "zone": zone.name(), "today": today.format("%Y-%m-%d").to_string(),
                                     "events": events, "texts": texts });
                Ok(answer
                    .into_response()
                    .header(header::CACHE_CONTROL, "max-age=60"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(starts: &str, repeats: &str, until: &str) -> Item {
        Item {
            title: "Open day".into(),
            starts: starts.into(),
            repeats: repeats.into(),
            until: Some(until.into()),
            ..Item::default()
        }
    }

    fn days(item: &Item, from: &str, to: &str) -> Vec<String> {
        let at = |day: &str| time(&format!("{day}T00:00")).unwrap();
        let all = item.times(at(from), at(to)).into_iter();
        all.map(|(at, _)| at.format("%m-%d").to_string()).collect()
    }

    #[test]
    fn what_comes_back() {
        let weekly = item("2026-12-28T20:00", WEEK, "2027-01-11");
        assert_eq!(
            days(&weekly, "2026-12-01", "2027-12-01"),
            ["12-28", "01-04", "01-11"]
        );
        assert_eq!(days(&weekly, "2026-12-30", "2027-01-05"), ["01-04"]);
        let monthly = item("2027-01-31T20:00", MONTH, "2027-05-31");
        assert_eq!(
            days(&monthly, "2027-01-01", "2027-12-01"),
            ["01-31", "03-31", "05-31"]
        );
        let once = item("2026-12-28T20:00", NEVER, "2026-01-01");
        assert_eq!(days(&once, "2026-12-01", "2027-12-01"), ["12-28"]);
        // Still going on.
        let mut long = item("2026-12-28T20:00", NEVER, "");
        long.ends = Some("2027-01-03T20:00".into());
        assert_eq!(days(&long, "2027-01-01", "2027-12-01"), ["12-28"]);
        assert!(days(&long, "2027-01-04", "2027-12-01").is_empty());
    }

    #[test]
    fn mistakes_are_told() {
        let why = |item: Item| item.checked().unwrap_err().message;
        assert!(why(item("", NEVER, "")).contains("starts"));
        assert!(why(item("2026-12-28T20:00", WEEK, "")).contains("Until when"));
        assert!(why(item("2026-12-28T20:00", WEEK, "2026-12-01")).contains("before the first"));
        let mut wrong = item("2026-12-28T20:00", NEVER, "");
        wrong.link = "javascript:alert(1)".into();
        assert!(why(wrong).contains("link"));
    }

    #[test]
    fn a_file_for_other_calendars() {
        let zone = Tz::Europe__Brussels;
        let at = |text| {
            in_utc(zone, time(text).unwrap())
                .format("%H:%M")
                .to_string()
        };
        assert_eq!(
            (at("2026-12-28T20:00"), at("2026-07-28T20:00")),
            ("19:00".into(), "18:00".into())
        );
        assert_eq!(
            at("2027-03-28T02:30"),
            "01:30",
            "an hour that doesn't exist"
        );
        let mut text = String::new();
        line(
            &mut text,
            "SUMMARY",
            &format!("a,b;c\\d\ne {}", "é".repeat(60)),
        );
        assert!(text.starts_with("SUMMARY:a\\,b\\;c\\\\d\\ne é"));
        assert!(text.split("\r\n").all(|line| line.len() <= 75), "{text}");
    }
}
