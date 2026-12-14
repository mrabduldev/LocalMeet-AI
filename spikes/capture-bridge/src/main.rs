use serde_json::{Value, json};
use std::io::{Error, Write};
use std::process::{Command, Stdio};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let helper = std::env::current_exe()?.with_file_name("CaptureProbe");
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if !arguments.is_empty() {
        let status = Command::new(helper).args(arguments).status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
    let mut child = Command::new(helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let request = json!({"version": 1, "id": 1, "method": "preflight"});
    {
        let mut input = child.stdin.take().ok_or_else(|| Error::other("missing helper stdin"))?;
        writeln!(input, "{request}")?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(Error::other(format!("capture helper exited with {}", output.status)).into());
    }
    let response: Value = serde_json::from_slice(&output.stdout)?;
    if response["version"] != request["version"] || response["id"] != request["id"] || !response["result"].is_object() {
        return Err(Error::other("unexpected capture helper response").into());
    }
    println!("{}", serde_json::to_string_pretty(&response)?);
    Ok(())
}
