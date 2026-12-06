// Temporary diagnostic: print assessments for commands that were held in a session.
use super::{RiskContext, assess};

fn ctx() -> RiskContext {
    RiskContext {
        working_dir: Some(std::path::PathBuf::from("/work/proj")),
        home_dir: Some(std::path::PathBuf::from("/home/tester")),
    }
}

#[test]
fn scratch_print_held_commands() {
    let cases = [
        // curl writing to a computed filename (the .js download loop)
        r#"n=$((n+1)); f=$(printf "%02d" $n).js; curl -sS --max-time 40 -o "$f" "$u""#,
        r#"while read u; do curl -sS -o "$f" "$u"; done < urls.txt"#,
        // curl -w with a %-format (also flagged for %)
        r#"curl -sS --max-time 20 -w "%{http_code}" -o /dev/null "$u""#,
        // curl cookie-jar to a variable
        r#"curl -sS -c "$jar" -b "$jar" "$u""#,
        // plain redirect to a computed file inside cwd
        r#"curl -sS "$u" > "$out""#,
        r#"f=$(mktemp); echo x > "$f""#,
    ];
    for cmd in cases {
        let a = assess(cmd, &ctx());
        println!("LEVEL={:?}  CMD={cmd}", a.level);
        for f in &a.findings {
            println!(
                "   finding: {:?} target={:?} reason={}",
                f.level, f.target, f.reason
            );
        }
    }
}
