//! Stands in for a session process in `tests/start.rs`: it tells the test what it
//! was started with and then does as the test says. It is no part of the product.
//!
//! The test tells it by variables. The connection on which it tells the test what it
//! got stays open for as long as it lives, so that its end shows there.

use std::fmt::Write as _;
use std::io::{self, Read as _, Write as _};
use std::net::TcpStream;
use std::time::Duration;

fn main() -> io::Result<()> {
    let told = |name: &str| std::env::var(name).map_err(io::Error::other);
    let mut got = format!("number {}\n", std::process::id());
    for argument in std::env::args().skip(1) {
        let _ = writeln!(got, "argument {argument:?}");
    }
    for (name, value) in std::env::vars_os() {
        let (name, value) = (name.to_string_lossy(), value.to_string_lossy());
        let _ = writeln!(got, "variable {:?}", format!("{name}={value}"));
    }
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let _ = writeln!(got, "input {input:?}\nthat is all");
    let mut test = TcpStream::connect(told("STAND_IN_TELLS")?)?;
    test.write_all(got.as_bytes())?;
    // Until the test has all of it: what it has not read is lost on Windows when this
    // process is ended, which an answer can bring about.
    test.read_exact(&mut [0])?;

    let mut output = io::stdout().lock();
    output.write_all(told("STAND_IN_SAYS")?.as_bytes())?;
    output.flush()?;
    if told("STAND_IN_STAYS")? == "yes" {
        // The test ends it long before.
        std::thread::sleep(Duration::from_secs(600));
    }
    Ok(())
}
