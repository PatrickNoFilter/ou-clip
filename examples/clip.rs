//! Development helper for the smoke test: set or read the X11 clipboard.
//!
//!   cargo run --example clip -- text "hello"
//!   cargo run --example clip -- html "<b>hello</b>" "hello"
//!   cargo run --example clip -- files /tmp/a.txt /tmp/b.txt
//!   cargo run --example clip -- read
//!
//! Set modes stay alive for two seconds so another process can read the
//! selection (X11 clipboard ownership is process-bound).

use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext};

fn clip<T>(result: clipboard_rs::Result<T>) -> anyhow::Result<T> {
    result.map_err(|error| anyhow::anyhow!("{error}"))
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ctx = clip(ClipboardContext::new())?;
    match args.first().map(String::as_str) {
        Some("text") => {
            clip(ctx.set_text(args[1..].join(" ")))?;
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        Some("html") => {
            let html = args.get(1).cloned().unwrap_or_default();
            let text = args.get(2).cloned().unwrap_or_else(|| html.clone());
            clip(ctx.set(vec![
                ClipboardContent::Html(html),
                ClipboardContent::Text(text),
            ]))?;
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        Some("files") => {
            clip(ctx.set_files(args[1..].to_vec()))?;
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        Some("read") => {
            for format in clip(ctx.available_formats())? {
                println!("format: {format}");
            }
            if let Ok(text) = ctx.get_text() {
                println!("text: {text}");
            }
            if let Ok(html) = ctx.get_html() {
                println!("html: {html}");
            }
            if let Ok(files) = ctx.get_files() {
                for file in files {
                    println!("file: {file}");
                }
            }
        }
        _ => {
            eprintln!("usage: clip text|html|files ... | read");
        }
    }
    Ok(())
}
