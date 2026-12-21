//! The brief as a web page: the same narrative, plus graphics a terminal cannot draw.
//! The assistant may supply an HTML fragment (inline SVG diagrams, charts); the
//! page adds the day's plan and project progress from the data.

use crate::db::{data_dir, today, Db, Todo, View};
use anyhow::Result;
use chrono::NaiveDate;
use std::path::PathBuf;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// "# " headings, "- " bullets and paragraphs → HTML.
fn text_to_html(text: &str) -> String {
    let mut out = String::new();
    let mut in_list = false;
    let mut para: Vec<String> = Vec::new();
    let flush = |out: &mut String, para: &mut Vec<String>| {
        if !para.is_empty() {
            out.push_str(&format!("<p>{}</p>\n", para.join(" ")));
            para.clear();
        }
    };
    for line in text.lines().map(str::trim) {
        let bullet = line.strip_prefix("- ");
        if in_list && bullet.is_none() {
            out.push_str("</ul>\n");
            in_list = false;
        }
        if let Some(h) = line.strip_prefix("# ") {
            flush(&mut out, &mut para);
            out.push_str(&format!("<h2>{}</h2>\n", esc(h)));
        } else if let Some(b) = bullet {
            flush(&mut out, &mut para);
            if !in_list {
                out.push_str("<ul>\n");
                in_list = true;
            }
            out.push_str(&format!("<li>{}</li>\n", esc(b)));
        } else if line.is_empty() {
            flush(&mut out, &mut para);
        } else {
            para.push(esc(line));
        }
    }
    flush(&mut out, &mut para);
    if in_list {
        out.push_str("</ul>\n");
    }
    out
}

fn plan_html(todos: &[Todo]) -> String {
    if todos.is_empty() {
        return "<p class=\"muted\">Nothing planned for this day.</p>".into();
    }
    let mut out = String::new();
    let mut last: Option<&Option<String>> = None;
    for t in todos {
        if last != Some(&t.project) {
            if last.is_some() {
                out.push_str("</ul>");
            }
            out.push_str(&format!("<h3>{}</h3><ul class=\"plan\">", esc(t.project.as_deref().unwrap_or("No project"))));
            last = Some(&t.project);
        }
        out.push_str(&format!(
            "<li class=\"{}\"><span class=\"dot\"></span><span>{}</span></li>",
            t.status,
            esc(&t.title)
        ));
    }
    out.push_str("</ul>");
    out
}

pub fn render(db: &Db, day: &str) -> Result<String> {
    let brief = db.brief(day)?;
    let date = NaiveDate::parse_from_str(day, "%Y-%m-%d").map(|d| d.format("%A %-d %B").to_string()).unwrap_or(day.into());
    let narrative = match &brief {
        Some(b) => b.html.clone().unwrap_or_else(|| text_to_html(&b.text)),
        None => "<p class=\"muted\">No brief has been written for this day yet.</p>".into(),
    };
    let byline = brief.as_ref().map(|b| format!("Written by {} · {}", esc(&b.author), esc(&b.updated_at[..16].replace('T', " ")))).unwrap_or_default();

    let mut plan: Vec<Todo> = if day == today() {
        db.list(View::Today, None)?
    } else {
        db.list(View::All, None)?
            .into_iter()
            .filter(|t| t.planned_for.as_deref() == Some(day) || t.done_at.as_deref().is_some_and(|d| d.starts_with(day)))
            .collect()
    };
    plan.sort_by(|a, b| {
        (a.project.is_none(), a.project.as_deref().map(str::to_lowercase), a.ord)
            .partial_cmp(&(b.project.is_none(), b.project.as_deref().map(str::to_lowercase), b.ord))
            .unwrap()
    });

    let mut projects = String::new();
    for p in db.projects()? {
        let total = p.todo + p.doing + p.done;
        if total == 0 {
            continue;
        }
        let pct = |n: i64| n as f64 * 100.0 / total as f64;
        projects.push_str(&format!(
            "<div class=\"proj\"><div class=\"proj-name\">{}</div>\
             <div class=\"bar\"><i class=\"done\" style=\"width:{:.1}%\"></i><i class=\"doing\" style=\"width:{:.1}%\"></i></div>\
             <div class=\"proj-num\">{}/{} done{}</div></div>",
            esc(p.name.as_deref().unwrap_or("No project")),
            pct(p.done),
            pct(p.doing),
            p.done,
            total,
            if p.doing > 0 { format!(" · {} in progress", p.doing) } else { String::new() }
        ));
    }

    Ok(format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Brief · {date}</title>
<style>
:root {{ --bg:#fbfaf7; --fg:#1d1c1a; --muted:#77736b; --line:#e4e0d6; --accent:#0e7490; --done:#3f8f5b; --doing:#c98a12; --card:#ffffff; }}
@media (prefers-color-scheme: dark) {{ :root {{ --bg:#16171a; --fg:#e9e7e2; --muted:#9a968d; --line:#2c2e33; --accent:#5cc4d8; --done:#6cbf88; --doing:#e0b04a; --card:#1d1f23; }} }}
* {{ box-sizing:border-box; }}
body {{ margin:0; background:var(--bg); color:var(--fg); font:17px/1.6 -apple-system,BlinkMacSystemFont,"Segoe UI",Helvetica,Arial,sans-serif; }}
main {{ max-width:720px; margin:0 auto; padding:56px 20px 80px; }}
.eyebrow {{ color:var(--accent); font-size:13px; font-weight:600; letter-spacing:.08em; text-transform:uppercase; }}
h1 {{ font-size:34px; line-height:1.15; margin:6px 0 4px; letter-spacing:-.01em; }}
.byline {{ color:var(--muted); font-size:14px; margin-bottom:28px; }}
h2 {{ font-size:13px; font-weight:600; letter-spacing:.08em; text-transform:uppercase; color:var(--accent); margin:36px 0 10px; }}
h3 {{ font-size:15px; margin:18px 0 6px; }}
p {{ margin:0 0 12px; }} ul {{ margin:0 0 12px; padding-left:20px; }} li {{ margin:5px 0; }}
.muted {{ color:var(--muted); }}
figure {{ margin:20px 0; padding:18px; background:var(--card); border:1px solid var(--line); border-radius:10px; }}
figure svg {{ display:block; width:100%; height:auto; }}
figcaption {{ color:var(--muted); font-size:14px; margin-top:10px; }}
hr {{ border:0; border-top:1px solid var(--line); margin:44px 0 0; }}
ul.plan {{ list-style:none; padding:0; }} ul.plan li {{ display:flex; gap:10px; align-items:baseline; }}
.dot {{ flex:none; width:9px; height:9px; border-radius:50%; border:1.5px solid var(--muted); transform:translateY(-1px); }}
li.doing .dot {{ background:var(--doing); border-color:var(--doing); }}
li.done .dot {{ background:var(--done); border-color:var(--done); }} li.done span:last-child {{ color:var(--muted); text-decoration:line-through; }}
.proj {{ display:grid; grid-template-columns:minmax(120px,1fr) 2fr auto; gap:14px; align-items:center; margin:10px 0; font-size:15px; }}
.bar {{ display:flex; height:8px; background:var(--line); border-radius:4px; overflow:hidden; }}
.bar i.done {{ background:var(--done); }} .bar i.doing {{ background:var(--doing); }}
.proj-num {{ color:var(--muted); font-size:14px; white-space:nowrap; }}
@media (max-width:520px) {{ .proj {{ grid-template-columns:1fr; gap:4px; }} h1 {{ font-size:28px; }} }}
</style></head><body><main>
<div class="eyebrow">Daily brief</div>
<h1>{date}</h1>
<div class="byline">{byline}</div>
{narrative}
<hr>
<h2>Planned for this day</h2>
{plan}
<h2>Projects</h2>
{projects}
</main></body></html>
"#,
        plan = plan_html(&plan),
    ))
}

/// Write the page next to the database and return its path.
pub fn write(db: &Db, day: &str) -> Result<PathBuf> {
    let path = data_dir().join(format!("brief-{day}.html"));
    std::fs::write(&path, render(db, day)?)?;
    Ok(path)
}
