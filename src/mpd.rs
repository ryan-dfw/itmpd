//! A small blocking client for MPD's text protocol, including the binary
//! replies used for album art.

use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// One `key: value` line of an MPD reply. Keys are lowercased.
pub type Pair = (String, String);

pub struct Mpd {
    reader: BufReader<TcpStream>,
}

/// `value` as a double-quoted MPD argument.
pub fn quote(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// MPD's address from `MPD_HOST` / `MPD_PORT`, defaulting to `127.0.0.1:6600`.
pub fn address() -> String {
    let host = std::env::var("MPD_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("MPD_PORT").unwrap_or_else(|_| "6600".into());
    format!("{host}:{port}")
}

impl Mpd {
    pub fn connect(address: &str) -> Result<Self> {
        let stream = TcpStream::connect(address)
            .with_context(|| format!("Couldn't connect to MPD at {address}"))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut reader = BufReader::new(stream);
        let greeting = read_line(&mut reader)?;
        if !greeting.starts_with("OK MPD") {
            bail!("Unexpected MPD greeting: {greeting}");
        }
        Ok(Self { reader })
    }

    fn send(&mut self, command: &str) -> Result<()> {
        if command.contains('\n') {
            bail!("MPD command contains a newline");
        }
        // One write per command: a separate newline would be held back until
        // MPD acknowledges the first part, about 40 ms.
        self.reader
            .get_mut()
            .write_all(format!("{command}\n").as_bytes())?;
        Ok(())
    }

    /// Sends `command` and returns its reply as pairs.
    pub fn command(&mut self, command: &str) -> Result<Vec<Pair>> {
        self.send(command)?;
        let mut pairs = Vec::new();
        loop {
            let line = read_line(&mut self.reader)?;
            if line == "OK" {
                return Ok(pairs);
            }
            if line.starts_with("ACK ") {
                bail!("MPD: {line}");
            }
            if let Some((key, value)) = line.split_once(": ") {
                pairs.push((key.to_ascii_lowercase(), value.to_owned()));
            }
        }
    }

    /// Sends several commands as one command list; MPD runs them in order
    /// and stops at the first error.
    pub fn command_list(&mut self, commands: &[String]) -> Result<()> {
        let mut text = String::from("command_list_begin");
        for command in commands {
            text.push('\n');
            text.push_str(command);
        }
        text.push_str("\ncommand_list_end\n");
        self.reader.get_mut().write_all(text.as_bytes())?;
        loop {
            let line = read_line(&mut self.reader)?;
            if line == "OK" {
                return Ok(());
            }
            if line.starts_with("ACK ") {
                bail!("MPD: {line}");
            }
        }
    }

    /// Reads a whole binary object with `readpicture` or `albumart`, which
    /// MPD sends in chunks. `None` if MPD has no picture for `uri`.
    pub fn read_binary(&mut self, command: &str, uri: &str) -> Result<Option<Vec<u8>>> {
        let mut data = Vec::new();
        loop {
            self.send(&format!("{command} {} {}", quote(uri), data.len()))?;
            let mut total = None;
            loop {
                let line = read_line(&mut self.reader)?;
                if line == "OK" {
                    break;
                }
                if line.starts_with("ACK ") {
                    bail!("MPD: {line}");
                }
                if let Some(size) = line.strip_prefix("size: ") {
                    total = Some(size.parse::<usize>().context("Bad binary size")?);
                } else if let Some(length) = line.strip_prefix("binary: ") {
                    let length = length.parse::<usize>().context("Bad binary length")?;
                    let start = data.len();
                    data.resize(start + length, 0);
                    self.reader.read_exact(&mut data[start..])?;
                    let mut newline = [0u8; 1];
                    self.reader.read_exact(&mut newline)?;
                }
            }
            match total {
                None => return Ok(None),
                Some(total) if data.len() >= total => return Ok(Some(data)),
                Some(_) => {}
            }
        }
    }
}

fn read_line(reader: &mut BufReader<TcpStream>) -> Result<String> {
    let mut bytes = Vec::new();
    let read = reader
        .read_until(b'\n', &mut bytes)
        .context("Lost connection to MPD")?;
    if read == 0 {
        bail!("MPD closed the connection");
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    Play,
    Pause,
    #[default]
    Stop,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub state: State,
    pub volume: Option<u8>,
    pub elapsed: f64,
    pub duration: f64,
}

impl Status {
    pub fn parse(pairs: &[Pair]) -> Self {
        let mut status = Self::default();
        for (key, value) in pairs {
            match key.as_str() {
                "state" => {
                    status.state = match value.as_str() {
                        "play" => State::Play,
                        "pause" => State::Pause,
                        _ => State::Stop,
                    }
                }
                "volume" => {
                    status.volume = value.parse::<i32>().ok().and_then(|v| u8::try_from(v).ok())
                }
                "elapsed" => status.elapsed = value.parse().unwrap_or(0.0),
                "duration" => status.duration = value.parse().unwrap_or(0.0),
                _ => {}
            }
        }
        status
    }
}

/// The value of the first `key` in `pairs`.
pub fn get<'a>(pairs: &'a [Pair], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}
