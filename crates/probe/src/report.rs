//! Plain-text diagnostic report.
//!
//! The report deliberately contains hardware and software facts only. It never
//! collects host names, user names, IP or MAC addresses, serial numbers or file
//! paths of the user profile, so it can be pasted into an issue as is.

use std::fmt::Write as _;

/// One `key: value` line of a section.
#[derive(Debug, Clone)]
pub struct Row {
    pub key: String,
    pub value: String,
}

/// Named group of rows.
#[derive(Debug, Clone)]
pub struct Section {
    pub title: &'static str,
    rows: Vec<Row>,
}

impl Section {
    fn new(title: &'static str) -> Self {
        Self {
            title,
            rows: Vec::new(),
        }
    }

    pub fn add(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.rows.push(Row {
            key: key.into(),
            value: value.into(),
        });
        self
    }

    /// Records a failed probe instead of aborting the whole report.
    pub fn add_error(
        &mut self,
        key: impl Into<String>,
        error: impl std::fmt::Display,
    ) -> &mut Self {
        self.add(key, format!("unavailable ({error})"))
    }

    #[cfg(test)]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
}

/// Ordered collection of sections.
#[derive(Debug, Clone)]
pub struct Report {
    pub title: String,
    sections: Vec<Section>,
}

impl Report {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            sections: Vec::new(),
        }
    }

    pub fn section(&mut self, title: &'static str) -> &mut Section {
        self.sections.push(Section::new(title));
        // The section was just pushed, so it is always present.
        let last = self.sections.len() - 1;
        &mut self.sections[last]
    }

    #[cfg(test)]
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{}", self.title);
        for section in &self.sections {
            let width = section
                .rows
                .iter()
                .map(|row| row.key.chars().count())
                .max()
                .unwrap_or(0);
            let _ = writeln!(out);
            let _ = writeln!(out, "[{}]", section.title);
            for row in &section.rows {
                let pad = width.saturating_sub(row.key.chars().count());
                let _ = writeln!(out, "  {}{} : {}", row.key, " ".repeat(pad), row.value);
            }
        }
        out
    }
}

/// Formats a Unix timestamp as `YYYY-MM-DDTHH:MM:SSZ` (UTC, no leap seconds).
pub fn format_utc(unix_secs: u64) -> String {
    let days = unix_secs / 86_400;
    let secs_of_day = unix_secs % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's `civil_from_days`, valid for the proleptic Gregorian calendar.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn renders_aligned_rows() {
        let mut report = Report::new("probe 0.1.0");
        report
            .section("system")
            .add("os", "Debian")
            .add("kernel", "6.1");
        let text = report.render();
        assert!(text.starts_with("probe 0.1.0\n"));
        assert!(text.contains("[system]\n  os     : Debian\n  kernel : 6.1\n"));
    }

    #[test]
    fn sections_and_rows_are_accessible() {
        let mut report = Report::new("probe");
        report.section("a").add("k", "v");
        report.section("b");
        assert_eq!(report.sections().len(), 2);
        assert_eq!(report.sections()[0].rows().len(), 1);
        assert_eq!(report.sections()[0].rows()[0].value, "v");
    }

    #[test]
    fn errors_do_not_break_the_report() {
        let mut report = Report::new("probe");
        report.section("x").add_error("thing", "no bus");
        assert!(report.render().contains("thing : unavailable (no bus)"));
    }

    #[test]
    fn unix_timestamps_are_formatted_as_utc() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
    }
}
