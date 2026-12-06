//! Tiny HTML helpers. Every dynamic value goes through [`esc`].

pub fn esc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub const STYLE: &str = "\
body{font:15px/1.45 system-ui,-apple-system,Segoe UI,sans-serif;margin:0;color:#1d232a;background:#f6f7f9}
header{background:#1f3a5f;color:#fff;padding:.6rem 1.2rem;display:flex;gap:1.2rem;align-items:center;flex-wrap:wrap}
header a{color:#fff;text-decoration:none}header a.on{font-weight:700;text-decoration:underline}
header .brand{font-weight:700;margin-right:.6rem}
nav.ent{display:flex;gap:.6rem;flex-wrap:wrap;align-items:center}
nav.ent span{opacity:.75}
main{max-width:64rem;margin:1.2rem auto;padding:0 1.2rem}
section{background:#fff;border:1px solid #dde1e6;border-radius:8px;padding:1rem 1.2rem;margin:0 0 1.2rem}
h1{font-size:1.35rem;margin:.2rem 0 1rem}h2{font-size:1.1rem;margin:0 0 .7rem}
table{border-collapse:collapse;width:100%}th,td{text-align:left;padding:.35rem .5rem;border-bottom:1px solid #e6e9ed;vertical-align:top}
th{font-weight:600;color:#4a5563;font-size:.85rem}
label{display:block;margin:.35rem 0}form.inline{display:flex;gap:.3rem;margin:0}label span{display:inline-block;min-width:9rem;color:#4a5563}
input,select{font:inherit;padding:.25rem .4rem;border:1px solid #b9c0c9;border-radius:4px}
button{font:inherit;padding:.35rem .9rem;border-radius:4px;border:1px solid #1f3a5f;background:#1f3a5f;color:#fff;cursor:pointer}
button.alt{background:#fff;color:#1f3a5f}
.ok{color:#126b2f}.warn{color:#8a5a00}.skip{color:#5b6573}.err{color:#a11d1d}.muted{color:#5b6573;font-size:.9rem}
.notice{padding:.6rem .8rem;border-radius:6px;margin:0 0 1rem;background:#e8f1fb;border:1px solid #b8d2ee}
.notice.err{background:#fbeaea;border-color:#eebcbc}
.fix{margin:.6rem 0 .2rem;padding:.6rem .8rem;background:#fafbfc;border:1px dashed #c4cbd3;border-radius:6px}
.row{display:flex;gap:1.2rem;flex-wrap:wrap}.row>form{flex:1 1 20rem}
code{background:#eef0f3;padding:0 .25rem;border-radius:3px}
.num{text-align:right;font-variant-numeric:tabular-nums}
form.filters{display:flex;gap:1rem;flex-wrap:wrap;align-items:end;margin:0 0 1rem}
";

/// Full page. `nav` is already-escaped HTML.
pub fn page(title: &str, nav: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{} · ya</title><link rel=\"stylesheet\" href=\"/style.css\"></head>\
<body><header><a class=\"brand\" href=\"/\">your-accounting</a>{nav}</header><main>{body}</main></body></html>",
        esc(title)
    )
}

pub fn option(value: &str, label: &str, selected: bool) -> String {
    format!(
        "<option value=\"{}\"{}>{}</option>",
        esc(value),
        if selected { " selected" } else { "" },
        esc(label)
    )
}

pub fn hidden(name: &str, value: &str) -> String {
    format!(
        "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
        esc(name),
        esc(value)
    )
}
