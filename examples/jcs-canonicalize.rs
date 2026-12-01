use std::error::Error;
use std::io::{self, BufRead, Write};

fn main() -> Result<(), Box<dyn Error>> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut output = stdout.lock();

    for line in stdin.lock().lines() {
        let line = line?;
        let value: serde_json::Value = serde_json::from_str(&line)?;
        let canonical = serde_jcs::to_vec(&value)?;
        output.write_all(&canonical)?;
        output.write_all(b"\n")?;
    }

    Ok(())
}
