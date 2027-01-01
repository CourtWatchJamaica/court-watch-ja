/// Parish Court case-list scraper.
///
/// Fetches the Drupal taxonomy RSS feed for each parish and extracts PDF URLs
/// from the HTML-escaped <description> field of each <item>.  This is the only
/// data source; no HTML scraping, no seeds, no junk filtering.
use chrono::NaiveDate;
use regex::Regex;
use sqlx::PgPool;
use std::path::Path;
use std::time::Duration;
use tokio::time::sleep;
use tracing::{info, warn};

use super::ScraperState;
use crate::{db::queries, utils::pdf as pdf_utils};

/// One RSS feed per parish.  Term IDs discovered from each parish taxonomy page.
/// Kingston and St. Andrew share a "corporate area" page with no taxonomy RSS feed.
const PARISH_RSS_FEEDS: &[(&str, &str)] = &[
    ("Manchester",    "https://parishcourt.gov.jm/taxonomy/term/2/feed"),
    ("St. Elizabeth", "https://parishcourt.gov.jm/taxonomy/term/3/feed"),
    ("Westmoreland",  "https://parishcourt.gov.jm/taxonomy/term/4/feed"),
    ("Hanover",       "https://parishcourt.gov.jm/taxonomy/term/5/feed"),
    ("St. James",     "https://parishcourt.gov.jm/taxonomy/term/6/feed"),
    ("Trelawny",      "https://parishcourt.gov.jm/taxonomy/term/7/feed"),
    ("St. Ann",       "https://parishcourt.gov.jm/taxonomy/term/8/feed"),
    ("Portland",      "https://parishcourt.gov.jm/taxonomy/term/9/feed"),
    ("Clarendon",     "https://parishcourt.gov.jm/taxonomy/term/10/feed"),
    ("St. Thomas",    "https://parishcourt.gov.jm/taxonomy/term/12/feed"),
    ("St. Mary",      "https://parishcourt.gov.jm/taxonomy/term/16/feed"),
    ("St. Catherine", "https://parishcourt.gov.jm/taxonomy/term/17/feed"),
];

#[derive(Debug)]
struct ParsedRow {
    accused_name: Option<String>,
    offence: Option<String>,
    status: Option<String>,
    case_type: String,
}

pub async fn run(
    pool: &PgPool,
    state: &mut ScraperState,
    _cutoff: NaiveDate,
    client: &reqwest::Client,
    pdf_dir: &str,
) -> anyhow::Result<usize> {
    info!(
        "[Parish Cases] Starting RSS scrape ({} parish feeds)",
        PARISH_RSS_FEEDS.len()
    );

    let mut total_in_rss = 0usize;
    let mut total_downloaded = 0usize;
    let mut total_inserted = 0usize;

    for (parish, rss_url) in PARISH_RSS_FEEDS {
        sleep(Duration::from_secs(2)).await;
        info!("[Parish Cases] {parish} — fetching {rss_url}");

        let rss_xml = match fetch_text(client, rss_url).await {
            Some(x) => x,
            None => {
                warn!("[Parish Cases] {parish} — RSS fetch failed, skipping");
                continue;
            }
        };

        let entries = extract_rss_entries(&rss_xml);
        total_in_rss += entries.len();
        info!(
            "[Parish Cases] {parish} — {} PDF(s) in RSS",
            entries.len()
        );

        for (pdf_url, title_date) in &entries {
            // The post title ("… for the week of July 20th, 2026") is the most
            // reliable date source: many filenames carry no date at all
            // (e.g. "Hanover Criminal Division 166.pdf") or a mistyped one.
            let week_of = title_date.or_else(|| date_from_url(pdf_url));

            // Backfill rows stored before the title date was used.
            if let Some(d) = week_of {
                match queries::backfill_parish_case_week(pool, pdf_url, d).await {
                    Ok(n) if n > 0 => info!(
                        "[Parish Cases] {parish} — backfilled week_of={d} on {n} row(s) from {pdf_url}"
                    ),
                    Ok(_) => {}
                    Err(e) => warn!("[Parish Cases] week_of backfill failed for {pdf_url}: {e}"),
                }
            }

            if state.parish_case_pdf_already_processed(pdf_url) {
                continue;
            }

            let filename = sanitize_filename(pdf_url);
            info!("[Parish Cases] Downloading {parish} — {filename}");

            let bytes = match pdf_utils::download_pdf(client, pdf_url).await {
                Ok(b) => b,
                Err(e) => {
                    warn!("[Parish Cases] Download failed for {pdf_url}: {e}");
                    continue;
                }
            };

            total_downloaded += 1;

            tokio::fs::create_dir_all(pdf_dir).await.ok();
            let dest = Path::new(pdf_dir).join(&filename);
            if let Err(e) = tokio::fs::write(&dest, &bytes).await {
                warn!("[Parish Cases] Write failed {}: {e}", dest.display());
            }

            let raw_text = extract_text_safe(&bytes, pdf_url).await;
            if raw_text.trim().is_empty() {
                warn!("[Parish Cases] No text from {filename}");
                state.mark_parish_case_pdf_processed(pdf_url.clone());
                sleep(Duration::from_secs(1)).await;
                continue;
            }

            // Length only: the text itself is names and charges, which do not
            // belong in the server logs.
            info!(
                "[Parish Cases] Extracted {} characters from {filename}",
                raw_text.chars().count()
            );

            let text = normalize_ocr_text(&raw_text);
            let rows = parse_case_rows(&text);

            let mut new_cases = 0usize;
            for row in &rows {
                match queries::upsert_parish_case(
                    pool,
                    parish,
                    row.accused_name.as_deref(),
                    row.offence.as_deref(),
                    row.status.as_deref(),
                    week_of,
                    pdf_url,
                    &row.case_type,
                )
                .await
                {
                    Ok(_) => {
                        new_cases += 1;
                        total_inserted += 1;
                    }
                    Err(e) => warn!("[Parish Cases] DB upsert failed: {e}"),
                }
            }

            info!(
                "[Parish Cases] {parish} ({filename}) — {} row(s) parsed, \
                 {new_cases} cases upserted",
                rows.len()
            );

            state.mark_parish_case_pdf_processed(pdf_url.clone());
            sleep(Duration::from_secs(2)).await;
        }
    }

    // Older PDFs have dropped out of the feeds (latest 10 posts only), so for
    // any rows still undated, retry the filename with the current patterns.
    match queries::undated_parish_case_pdf_urls(pool).await {
        Ok(urls) => {
            for url in urls {
                let Some(d) = date_from_url(&url) else { continue };
                match queries::backfill_parish_case_week(pool, &url, d).await {
                    Ok(n) if n > 0 => info!(
                        "[Parish Cases] backfilled week_of={d} on {n} row(s) from filename {url}"
                    ),
                    Ok(_) => {}
                    Err(e) => warn!("[Parish Cases] week_of backfill failed for {url}: {e}"),
                }
            }
        }
        Err(e) => warn!("[Parish Cases] could not list undated PDFs: {e}"),
    }

    info!(
        "[Parish Cases] RSS feed found {total_in_rss} PDFs. \
         Downloaded {total_downloaded} new PDFs, {total_inserted} cases upserted."
    );
    Ok(total_inserted)
}

// ── RSS ───────────────────────────────────────────────────────────────────────

/// Pull every `parishcourt.gov.jm/sites/default/files/…pdf` URL from RSS XML.
///
/// In the Drupal RSS feed, PDF URLs appear inside HTML-escaped `<description>`
/// content as `href=&quot;https://parishcourt.gov.jm/sites/default/files/…pdf&quot;`.
/// The character class `[^\s&<>"']` stops cleanly at the `&` of `&quot;`.
fn extract_pdf_urls_from_rss(xml: &str) -> Vec<String> {
    let re = Regex::new(
        r#"https://parishcourt\.gov\.jm/sites/default/files/[^\s&<>"']+\.pdf"#,
    )
    .expect("static regex");
    let mut seen = std::collections::HashSet::new();
    re.find_iter(xml)
        .map(|m| m.as_str().to_string())
        .filter(|u| seen.insert(u.clone()))
        .collect()
}

/// Pair every PDF URL in the feed with the week date parsed from the title of
/// the `<item>` it belongs to.  Falls back to a whole-document URL scan (no
/// dates) if the feed has no recognisable `<item>` blocks.
fn extract_rss_entries(xml: &str) -> Vec<(String, Option<NaiveDate>)> {
    let item_re = Regex::new(r"(?s)<item\b[^>]*>(.*?)</item>").expect("static regex");
    let title_re = Regex::new(r"(?s)<title>(.*?)</title>").expect("static regex");

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in item_re.captures_iter(xml) {
        let body = &item[1];
        let title_date = title_re
            .captures(body)
            .and_then(|c| date_from_text(&c[1].to_lowercase()));
        for url in extract_pdf_urls_from_rss(body) {
            if seen.insert(url.clone()) {
                out.push((url, title_date));
            }
        }
    }

    if out.is_empty() {
        return extract_pdf_urls_from_rss(xml)
            .into_iter()
            .map(|u| (u, None))
            .collect();
    }
    out
}

// ── HTTP ──────────────────────────────────────────────────────────────────────

async fn fetch_text(client: &reqwest::Client, url: &str) -> Option<String> {
    match client.get(url).send().await {
        Ok(r) if r.status().is_success() => match r.text().await {
            Ok(t) => Some(t),
            Err(e) => {
                warn!("[Parish Cases] Failed to read body from {url}: {e}");
                None
            }
        },
        Ok(r) => {
            warn!("[Parish Cases] {url} returned HTTP {} — skipping", r.status());
            None
        }
        Err(e) => {
            warn!("[Parish Cases] Network error for {url}: {e}");
            None
        }
    }
}

// ── Text extraction ───────────────────────────────────────────────────────────

/// Runs on Tokio's blocking-thread pool — pdftotext/pdftoppm/tesseract are
/// synchronous subprocess calls (with no timeout of their own) that would
/// otherwise stall an async worker thread indefinitely on a wedged process.
async fn extract_text_safe(bytes: &[u8], url: &str) -> String {
    use std::process::Command;

    let bytes = bytes.to_vec();
    let url = url.to_string();
    tokio::task::spawn_blocking(move || {
        let tmp_dir = std::env::temp_dir();
        let stem = sanitize_filename(&url).replace(".pdf", "");
        let pdf_path = tmp_dir.join(format!("{stem}_pc.pdf"));

        if std::fs::write(&pdf_path, &bytes).is_err() {
            return String::new();
        }
        let path_str = pdf_path.to_string_lossy().to_string();

        if let Ok(out) = Command::new("pdftotext")
            .args(["-layout", &path_str, "-"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).to_string();
                if text.trim().len() > 50 {
                    let _ = std::fs::remove_file(&pdf_path);
                    return text;
                }
            }
        }

        let png_base = tmp_dir.join(format!("{stem}_pc_page"));
        let png_base_str = png_base.to_string_lossy().to_string();
        let _ = Command::new("pdftoppm")
            .args(["-r", "200", "-l", "5", &path_str, &png_base_str])
            .output();

        let mut ocr_text = String::new();
        for i in 1..=5 {
            let ppm = tmp_dir.join(format!("{stem}_pc_page-{i:04}.ppm"));
            if !ppm.exists() {
                break;
            }
            if let Ok(out) = Command::new("tesseract")
                .arg(ppm.to_string_lossy().as_ref())
                .arg("stdout")
                .args(["--oem", "1", "--psm", "6"])
                .output()
            {
                if out.status.success() {
                    ocr_text.push_str(&String::from_utf8_lossy(&out.stdout));
                    ocr_text.push('\n');
                }
            }
            let _ = std::fs::remove_file(&ppm);
        }

        let _ = std::fs::remove_file(&pdf_path);
        ocr_text
    })
    .await
    .unwrap_or_default()
}

fn normalize_ocr_text(text: &str) -> String {
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

// ── Date helpers ──────────────────────────────────────────────────────────────

fn date_from_url(url: &str) -> Option<NaiveDate> {
    let decoded = percent_decode(url);
    let filename = decoded.split('/').last().unwrap_or("").to_lowercase();
    date_from_text(&filename)
}

/// Find a date in lowercase free text (a PDF filename or an RSS item title).
fn date_from_text(filename: &str) -> Option<NaiveDate> {
    let iso = Regex::new(r"(\d{4}-\d{2}-\d{2})").unwrap();
    if let Some(cap) = iso.captures(filename) {
        if let Ok(d) = NaiveDate::parse_from_str(&cap[1], "%Y-%m-%d") {
            return Some(d);
        }
    }

    let compact = Regex::new(r"(\d{4})(\d{2})(\d{2})").unwrap();
    if let Some(cap) = compact.captures(filename) {
        let s = format!("{}-{}-{}", &cap[1], &cap[2], &cap[3]);
        if let Ok(d) = NaiveDate::parse_from_str(&s, "%Y-%m-%d") {
            return Some(d);
        }
    }

    let dmy = Regex::new(r"(\d{1,2})\.(\d{1,2})\.(\d{2,4})").unwrap();
    if let Some(cap) = dmy.captures(filename) {
        let day: u32 = cap[1].parse().ok()?;
        let month: u32 = cap[2].parse().ok()?;
        let year_raw: i32 = cap[3].parse().ok()?;
        let year = if year_raw < 100 { 2000 + year_raw } else { year_raw };
        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
            return Some(d);
        }
    }

    let month_day = Regex::new(
        r"(?i)\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*[\s,\-]+(\d{1,2})(st|nd|rd|th)?[,\s\-]+(\d{4})",
    )
    .unwrap();
    if let Some(cap) = month_day.captures(filename) {
        let month = month_abbr_to_num(&cap[1])?;
        let day: u32 = cap[2].parse().ok()?;
        let year: i32 = cap[4].parse().ok()?;
        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
            return Some(d);
        }
    }

    // "week of may 26 to 29 2026" / "march 30th to 2nd april 2026"
    let month_range = Regex::new(
        r"(?i)\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\s+(\d{1,2})(st|nd|rd|th)?\s+to\s+.{0,20}?\b(\d{4})\b",
    )
    .unwrap();
    if let Some(cap) = month_range.captures(filename) {
        let month = month_abbr_to_num(&cap[1])?;
        let day: u32 = cap[2].parse().ok()?;
        let year: i32 = cap[4].parse().ok()?;
        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
            return Some(d);
        }
    }

    // "the 6th of July, 2020" / "6 July 2020"
    let day_month = Regex::new(
        r"(?i)\b(\d{1,2})(st|nd|rd|th)?\s+(of\s+)?(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*[,\s]+(\d{4})",
    )
    .unwrap();
    if let Some(cap) = day_month.captures(filename) {
        let day: u32 = cap[1].parse().ok()?;
        let month = month_abbr_to_num(&cap[4])?;
        let year: i32 = cap[5].parse().ok()?;
        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
            return Some(d);
        }
    }

    None
}

fn month_abbr_to_num(abbr: &str) -> Option<u32> {
    match abbr.to_lowercase().as_str() {
        "jan" => Some(1),  "feb" => Some(2),  "mar" => Some(3),
        "apr" => Some(4),  "may" => Some(5),  "jun" => Some(6),
        "jul" => Some(7),  "aug" => Some(8),  "sep" => Some(9),
        "oct" => Some(10), "nov" => Some(11), "dec" => Some(12),
        _ => None,
    }
}

fn percent_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let h1 = chars.next().unwrap_or('0');
            let h2 = chars.next().unwrap_or('0');
            if let Ok(byte) = u8::from_str_radix(&format!("{h1}{h2}"), 16) {
                out.push(byte as char);
                continue;
            }
        }
        out.push(c);
    }
    out
}

// ── Filename helper ───────────────────────────────────────────────────────────

fn sanitize_filename(url: &str) -> String {
    let raw = percent_decode(url.split('/').last().unwrap_or("parish_case.pdf"));
    raw.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

// ── Case row parser ───────────────────────────────────────────────────────────

/// Parse case rows from OCR text, tracking civil vs criminal sections.
///
/// Section is determined by header keywords:
///   civil section    → "plaintiff", "civil list", "civil division"
///   criminal section → "accused", "criminal list", "criminal division"
///
/// Civil rows:   PLAINTIFF | DEFENDANT | [MATTER] | STATUS
/// Criminal rows: ACCUSED  | OFFENCE…  | STATUS
///
/// Column boundaries: runs of 3+ spaces/tabs.
/// Status codes: 1–5 uppercase letters, optionally slash-separated (H/A, …).
fn parse_case_rows(text: &str) -> Vec<ParsedRow> {
    let col_sep = Regex::new(r"[ \t]{3,}").unwrap();
    let name_re = Regex::new(r"(?i)^[A-Za-z][A-Za-z'\-]+(,\s*|\s+)[A-Za-z]").unwrap();
    let status_re = Regex::new(r"^[A-Z]{1,5}(/[A-Z]{1,5})?$").unwrap();

    // Words that switch section context when found in a line
    const CIVIL_SIGNALS: &[&str] = &["plaintiff", "civil list", "civil division"];
    const CRIMINAL_SIGNALS: &[&str] = &["accused", "criminal list", "criminal division"];
    // Words that mean the line is metadata/header with no case data
    const SKIP_CONTENT: &[&str] = &[
        "offence", "offenses", "status", "defendant", "matter",
        "case no", "court list", "division", "parish", "week of", "page ", "continued",
    ];

    let mut is_civil = false; // default to criminal until a header says otherwise
    let mut rows = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.len() < 5 {
            continue;
        }
        let lower = line.to_lowercase();

        // Section switching — these lines are headers, not data rows
        if CIVIL_SIGNALS.iter().any(|kw| lower.contains(kw)) {
            is_civil = true;
            continue;
        }
        if CRIMINAL_SIGNALS.iter().any(|kw| lower.contains(kw)) {
            is_civil = false;
            continue;
        }
        if SKIP_CONTENT.iter().any(|kw| lower.contains(kw)) {
            continue;
        }

        let cols: Vec<&str> = col_sep
            .split(line)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        if cols.len() < 2 {
            continue;
        }

        let status_raw = cols[cols.len() - 1];
        if !status_re.is_match(status_raw) {
            continue;
        }

        let first = cols[0];
        if !name_re.is_match(first) {
            continue;
        }

        let (accused_name, offence, case_type) = if is_civil {
            // Civil: col[0]=plaintiff, col[1]=defendant (must look like a name), [col[2..n-1]=matter]
            if cols.len() < 3 || !name_re.is_match(cols[1]) {
                continue;
            }
            let defendant = title_case(cols[1]);
            let matter = if cols.len() >= 4 {
                cols[2..cols.len() - 1].join(" ")
            } else {
                String::new()
            };
            let offence_val = if matter.trim().is_empty() {
                defendant
            } else {
                format!("{defendant} — {matter}")
            };
            (title_case(first), offence_val, "civil")
        } else {
            // Criminal: col[0]=accused, col[1..n-1]=offence
            let offence_val = if cols.len() >= 3 {
                cols[1..cols.len() - 1].join(" ")
            } else {
                String::new()
            };
            (title_case(first), offence_val, "criminal")
        };

        if accused_name.split_whitespace().count() < 2 {
            continue;
        }

        rows.push(ParsedRow {
            accused_name: Some(accused_name),
            offence: if offence.trim().is_empty() {
                None
            } else {
                Some(offence.trim().to_string())
            },
            status: Some(status_raw.to_string()),
            case_type: case_type.to_string(),
        });
    }

    rows
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|word| {
            let (core, suffix) = if word.ends_with(',') {
                (&word[..word.len() - 1], ",")
            } else {
                (word, "")
            };
            let mut chars = core.chars();
            let titled = match chars.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
            };
            format!("{titled}{suffix}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_title_case_criminal_rows() {
        let ocr = "\
Riley, Coleman                         Unlawful wounding                          M
Harrison, Micheal                      Unlawful wounding                          M
Henderson, Ackiem                      Resisting Arrest                           M
Smith, John Edward                     Assault occasioning actual bodily harm      H
Brown, Peter                           Larceny                                    CPH
";
        let rows = parse_case_rows(ocr);
        assert_eq!(rows.len(), 5, "expected 5 rows, got {}: {rows:?}", rows.len());
        assert_eq!(rows[0].accused_name.as_deref(), Some("Riley, Coleman"));
        assert_eq!(rows[0].offence.as_deref(), Some("Unlawful wounding"));
        assert_eq!(rows[0].status.as_deref(), Some("M"));
        assert_eq!(rows[3].offence.as_deref(), Some("Assault occasioning actual bodily harm"));
        assert_eq!(rows[4].status.as_deref(), Some("CPH"));
    }

    #[test]
    fn skips_header_lines() {
        let ocr = "\
ACCUSED                                OFFENCE                                    STATUS
Riley, Coleman                         Unlawful wounding                          M
COURT LIST - CIVIL DIVISION
";
        let rows = parse_case_rows(ocr);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn parses_allcaps_names() {
        let ocr =
            "WILLIAMS, DWAYNE                       Ganja possession                           M\n";
        let rows = parse_case_rows(ocr);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].accused_name.as_deref(), Some("Williams, Dwayne"));
    }

    #[test]
    fn extracts_pdf_urls_from_rss() {
        let xml = r#"<description>&lt;a href=&quot;https://parishcourt.gov.jm/sites/default/files/Hanover%20Criminal%20Division%20158.pdf&quot; type=&quot;application/pdf&quot;&gt;Hanover Criminal Division 158.pdf&lt;/a&gt;</description>"#;
        let urls = extract_pdf_urls_from_rss(xml);
        assert_eq!(urls.len(), 1);
        assert!(urls[0].ends_with("Hanover%20Criminal%20Division%20158.pdf"));
    }

    #[test]
    fn rss_entries_take_week_from_item_title() {
        let xml = r#"<channel><title>The Parish Court - Hanover Parish Court</title>
<item><title>Hanover Parish Court - Criminal Court List for the week of July 20th, 2026</title>
<description>&lt;a href=&quot;https://parishcourt.gov.jm/sites/default/files/Hanover%20Criminal%20Division%20166.pdf&quot;&gt;x&lt;/a&gt;</description></item>
<item><title>Portland Parish Court List for week October 26, 2026 (Civil)</title>
<description>https://parishcourt.gov.jm/sites/default/files/October-26-2026-Civil.pdf</description></item>
<item><title>LIST OF CASES COMMENCING THE 6TH OF JULY, 2020</title>
<description>https://parishcourt.gov.jm/sites/default/files/Gun-Court.pdf</description></item>
<item><title>No date here</title>
<description>https://parishcourt.gov.jm/sites/default/files/Undated.pdf</description></item></channel>"#;
        let e = extract_rss_entries(xml);
        assert_eq!(e.len(), 4);
        assert_eq!(e[0].1, NaiveDate::from_ymd_opt(2026, 7, 20));
        assert_eq!(e[1].1, NaiveDate::from_ymd_opt(2026, 10, 26));
        assert_eq!(e[2].1, NaiveDate::from_ymd_opt(2020, 7, 6));
        assert_eq!(e[3].1, None);
    }

    #[test]
    fn filename_dates_still_parse() {
        let base = "https://parishcourt.gov.jm/sites/default/files/";
        assert_eq!(
            date_from_url(&format!("{base}October-26-2026-Civil.pdf")),
            NaiveDate::from_ymd_opt(2026, 10, 26)
        );
        assert_eq!(
            date_from_url(&format!("{base}May%2011%2C%202026%20Criminal.pdf")),
            NaiveDate::from_ymd_opt(2026, 5, 11)
        );
        assert_eq!(date_from_url(&format!("{base}Hanover%20Criminal%20Division%20166.pdf")), None);
        assert_eq!(
            date_from_url(&format!("{base}WEEK%20OF%20MAY%2018%20TO%2022%202026.pdf")),
            NaiveDate::from_ymd_opt(2026, 5, 18)
        );
        assert_eq!(
            date_from_url(&format!("{base}WEEK%20OF%20MARCH%2030TH%20%20TO%202ND%20APRIL%202026.pdf")),
            NaiveDate::from_ymd_opt(2026, 3, 30)
        );
        assert_eq!(
            date_from_url(&format!("{base}April-13-2026-Criminal.pdf")),
            NaiveDate::from_ymd_opt(2026, 4, 13)
        );
    }

    #[test]
    fn deduplicates_rss_urls() {
        let url = "https://parishcourt.gov.jm/sites/default/files/Test.pdf";
        let xml = format!("{url} {url}");
        let urls = extract_pdf_urls_from_rss(&xml);
        assert_eq!(urls.len(), 1);
    }

    #[test]
    fn detects_civil_section() {
        let ocr = "\
PLAINTIFF                              DEFENDANT                                  STATUS
Crawford, Ellis                        Wright, Wilford                            DJ
Daley, Charmaine                       Stephenson, Khani                          M
ACCUSED                                OFFENCE                                    STATUS
Brown, Peter                           Larceny                                    CPH
";
        let rows = parse_case_rows(ocr);
        assert_eq!(rows.len(), 3, "got {}: {rows:?}", rows.len());
        assert_eq!(rows[0].case_type, "civil");
        assert_eq!(rows[0].accused_name.as_deref(), Some("Crawford, Ellis"));
        assert_eq!(rows[0].offence.as_deref(), Some("Wright, Wilford"));
        assert_eq!(rows[1].case_type, "civil");
        assert_eq!(rows[2].case_type, "criminal");
        assert_eq!(rows[2].accused_name.as_deref(), Some("Brown, Peter"));
    }

    #[test]
    fn criminal_rows_have_criminal_case_type() {
        let ocr =
            "Riley, Coleman                         Unlawful wounding                          M\n";
        let rows = parse_case_rows(ocr);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].case_type, "criminal");
    }
}
