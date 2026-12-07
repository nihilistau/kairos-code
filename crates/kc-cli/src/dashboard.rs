//! `kc dashboard`: `eval/results.csv` as one static HTML page (stat tiles, score and wall-time charts over
//! runs, and the table), with no external assets, so it opens anywhere and can be committed or shared.

use serde_json::{Map, Value, json};
use std::path::PathBuf;

const TEMPLATE: &str = include_str!("dashboard.html");

#[derive(clap::Args)]
pub struct DashboardArgs {
    /// The results table `kc eval` appends to.
    #[arg(long, default_value = "eval/results.csv")]
    pub results: PathBuf,
    /// The page to write.
    #[arg(long, default_value = "eval/dashboard.html")]
    pub out: PathBuf,
}

/// The rows of a results CSV as objects keyed by the header. Fields hold no commas, except that the last
/// column (the run folder) may: it takes the rest of the line.
fn rows(csv: &str) -> Vec<Map<String, Value>> {
    let mut lines = csv.lines().filter(|l| !l.trim().is_empty());
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let cols: Vec<&str> = header.split(',').map(str::trim).collect();
    lines
        .map(|line| {
            cols.iter()
                .zip(line.splitn(cols.len(), ','))
                .map(|(c, v)| ((*c).to_owned(), Value::String(v.trim().to_owned())))
                .collect()
        })
        .collect()
}

/// The page for `csv`; `source` and `built` label it.
fn page(csv: &str, source: &str, built: &str) -> String {
    let data = json!({
        "meta": {"source": source, "built": built},
        "rows": rows(csv),
    });
    // Inside <script>, `</` could end the element early.
    let data = data.to_string().replace("</", "<\\/");
    TEMPLATE.replace("/*DATA*/", &data)
}

pub fn dashboard(a: DashboardArgs) -> Result<(), Box<dyn std::error::Error>> {
    let csv = std::fs::read_to_string(&a.results)
        .map_err(|e| format!("reading {}: {e}", a.results.display()))?;
    let n = rows(&csv).len();
    let html = page(
        &csv,
        &a.results.display().to_string(),
        &crate::eval::timestamp(),
    );
    if let Some(dir) = a.out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&a.out, html)?;
    println!("{n} runs -> {}", a.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_keep_commas_in_the_last_column() {
        let csv = "when,arm,run_dir\n20261207-0345,kc-staged,D:\\runs\\a,b\n\n";
        let r = rows(csv);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0]["arm"], "kc-staged");
        assert_eq!(r[0]["run_dir"], "D:\\runs\\a,b");
    }

    #[test]
    fn data_cannot_close_the_script() {
        let html = page("when,arm\nx,</script><b>", "r.csv", "20261208-0600");
        assert!(!html.contains("</script><b>"));
        assert!(html.contains("<\\/script><b>"));
        assert!(!html.contains("/*DATA*/"));
    }
}
