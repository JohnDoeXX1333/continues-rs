use continues::{config, js, registry, sessions};
use std::io::Write;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn oracle(args: &[String]) -> i32 {
    let out = std::io::stdout();
    let mut out = std::io::BufWriter::new(out.lock());
    let source = arg(args, "--source");
    match args.first().map(String::as_str) {
        Some("list") => {
            for s in sessions::discover(source.as_deref()) {
                let _ = writeln!(out, "{}", js::to_output(&js::stringify(&s.to_json())));
            }
            0
        }
        Some("handoffs") => {
            let cfg = config::preset(arg(args, "--preset").as_deref().unwrap_or("standard")).expect("preset");
            let mut list = sessions::discover(source.as_deref());
            if let Some(f) = arg(args, "--ids") {
                let ids: std::collections::HashSet<String> =
                    std::fs::read_to_string(f).unwrap_or_default().lines().map(String::from).collect();
                list.retain(|s| ids.contains(&format!("{}:{}", s.source, s.id)));
            }
            if let Some(n) = arg(args, "--limit") {
                let n: usize = n.parse().unwrap_or(usize::MAX);
                list = list.into_iter().take(n).collect();
            }
            for s in list {
                let a = registry::get(&s.source).unwrap();
                let (md, err) = match (a.extract)(&s, &cfg) {
                    Ok(c) => (serde_json::Value::String(c.markdown), serde_json::Value::Null),
                    Err(e) => (serde_json::Value::Null, serde_json::Value::String(e)),
                };
                let v = serde_json::json!({"id": s.id, "source": s.source, "markdown": md, "error": err});
                let _ = writeln!(out, "{}", js::to_output(&js::stringify(&v)));
            }
            0
        }
        _ => {
            eprintln!("usage: continues __oracle list|handoffs");
            2
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("__oracle") {
        std::process::exit(oracle(&args[1..]));
    }
    continues::log::init_from_env();
    continues::cli::install_sigint();
    let code = continues::cli::run(args);
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}
