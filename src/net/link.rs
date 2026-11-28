//! The control link (PROTOCOL.md §2): length-prefixed JSON over TLS 1.3,
//! both ends with self-signed certificates, pairing by a six-digit code.

use crate::config::identity::Identity;
use crate::config::{hostname, paired};
use crate::error::{Refused, Result};
use crate::protocol::{self, PAIRED_MAX, UNPAIRED_MAX, VERSION};
use openssl::ssl::{HandshakeError, Ssl, SslConnector, SslMethod, SslStream, SslVerifyMode, SslVersion};
use serde_json::{json, Value};
use std::io::{self, ErrorKind, Read, Write};
use std::time::{Duration, Instant};

/// What the link runs on: a TCP socket or a stream on the cable. Reads time
/// out, so that pings go out while nothing comes in.
pub trait Stream: Read + Write + Send {}

impl<T: Read + Write + Send> Stream for T {}

/// Asks the user to compare the code: (tablet's name, code) -> paired or not.
pub type Ask<'a> = &'a dyn Fn(&str, &str) -> bool;

pub struct Link {
    tls: SslStream<Box<dyn Stream>>,
    inbox: Vec<u8>,
    pub name: String,
}

impl Link {
    /// `expect`: the id the tablet announced, whose certificate must be the
    /// paired one. `ask`: pairing allowed, with this to show the code.
    pub fn open(stream: Box<dyn Stream>, expect: Option<&str>, ask: Option<Ask>) -> Result<Link> {
        let me = Identity::load()?;
        let tls = handshake(&me, stream)?;
        let theirs = tls.ssl().peer_certificate().ok_or("the tablet showed no certificate")?.to_der()?;
        let fingerprint = protocol::fingerprint(&theirs);

        if let Some(pinned) = expect.and_then(paired::by_id) {
            if pinned != fingerprint {
                return Err("an app announced as a paired tablet, with another certificate".into());
            }
        }

        let mut link = Link { tls, inbox: Vec::new(), name: "tablet".into() };
        let known = paired::all().contains_key(&fingerprint);
        link.send(&json!({"type": "hello", "name": hostname(), "version": VERSION, "paired": known, "pair": ask.is_some()}))?;

        let deadline = Instant::now() + Duration::from_secs(20);
        let hello = link.wait(UNPAIRED_MAX, deadline)?;
        link.name = hello["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("tablet").chars().take(64).collect();
        if hello["version"].as_i64() != Some(VERSION) {
            return Err(format!("{} speaks version {}, this PC {VERSION}: update both", link.name, hello["version"]).into());
        }

        if !known || hello["paired"] != json!(true) {
            let ask = ask.ok_or_else(|| Refused(format!("{} is not paired", link.name)))?;
            link.pair(&me, &theirs, ask, deadline)?;
        }

        // Stored again each time: the name may change, and a paired hello brings the tablet's Wi-Fi Direct group.
        paired::add(&fingerprint, &link.name, hello.get("p2p"));

        Ok(link)
    }

    /// The app commits to its nonce before seeing ours, so neither side can
    /// steer the code (PROTOCOL.md §2.2).
    fn pair(&mut self, me: &Identity, theirs: &[u8], ask: Ask, deadline: Instant) -> Result<()> {
        let commit = self.wait(UNPAIRED_MAX, deadline)?;

        let mut nonce = [0u8; 16];
        openssl::rand::rand_bytes(&mut nonce)?;
        self.send(&json!({"type": "pair-nonce", "nonce": protocol::hex(&nonce)}))?;

        let reveal = self.wait(UNPAIRED_MAX, deadline)?;
        let their_nonce = reveal["nonce"].as_str().and_then(protocol::unhex).filter(|n| n.len() == 16)
            .ok_or_else(|| Refused(format!("{} sent no number", self.name)))?;

        let expected = protocol::commitment(&their_nonce, theirs, &me.der());
        if commit["type"] != "pair-commit" || commit["commit"].as_str() != Some(&expected) {
            return Err(Refused(format!("{} broke its commitment: not paired", self.name)).into());
        }

        let code = protocol::pairing_code(&me.der(), theirs, &nonce, &their_nonce);
        eprintln!("link: pairing with {}, code {code}", self.name);
        let accepted = ask(&self.name, &code);
        self.send(&json!({"type": if accepted { "pair-ok" } else { "pair-no" }}))?;

        let answer = self.wait(UNPAIRED_MAX, Instant::now() + Duration::from_secs(150))?;
        if !accepted || answer["type"] != "pair-ok" {
            return Err(Refused(format!("not paired with {}", self.name)).into());
        }

        Ok(())
    }

    pub fn send(&mut self, message: &Value) -> Result<()> {
        let body = serde_json::to_vec(message)?;
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend(body);

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut at = 0;
        while at < frame.len() {
            match self.tls.write(&frame[at..]) {
                Ok(0) => return Err("the tablet closed the link".into()),
                Ok(n) => at += n,
                Err(e) if timed_out(&e) && Instant::now() < deadline => continue,
                Err(e) => return Err(e.into()),
            }
        }

        self.tls.flush()?;
        Ok(())
    }

    /// The next message, or `None` when nothing came within the stream's read timeout.
    pub fn poll(&mut self, limit: usize) -> Result<Option<Value>> {
        loop {
            if self.inbox.len() >= 4 {
                let n = u32::from_be_bytes(self.inbox[..4].try_into()?) as usize;
                if n == 0 || n > limit {
                    return Err(format!("a message of {n} bytes").into());
                }

                if self.inbox.len() >= 4 + n {
                    let message = serde_json::from_slice(&self.inbox[4..4 + n])?;
                    self.inbox.drain(..4 + n);
                    return Ok(Some(message));
                }
            }

            let mut chunk = [0u8; 4096];
            match self.tls.read(&mut chunk) {
                Ok(0) => return Err("the tablet closed the link".into()),
                Ok(n) => self.inbox.extend_from_slice(&chunk[..n]),
                Err(e) if timed_out(&e) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub fn wait(&mut self, limit: usize, deadline: Instant) -> Result<Value> {
        loop {
            if let Some(message) = self.poll(limit)? {
                return Ok(message);
            }
            if Instant::now() > deadline {
                return Err("the tablet did not answer in time".into());
            }
        }
    }

    pub fn request(&mut self, message: &Value) -> Result<Value> {
        self.send(message)?;
        self.wait(PAIRED_MAX, Instant::now() + Duration::from_secs(30))
    }

    /// Pings every 5 s until `stopped` or the tablet hangs up, then says stop.
    pub fn hold(&mut self, stopped: impl Fn() -> bool) -> Result<()> {
        let mut pinged = Instant::now();

        while !stopped() {
            self.poll(PAIRED_MAX)?;
            if pinged.elapsed() >= Duration::from_secs(5) {
                self.send(&json!({"type": "ping"}))?;
                pinged = Instant::now();
            }
        }

        let _ = self.send(&json!({"type": "stop"}));
        Ok(())
    }
}

fn handshake(me: &Identity, stream: Box<dyn Stream>) -> Result<SslStream<Box<dyn Stream>>> {
    let mut tls = SslConnector::builder(SslMethod::tls_client())?;
    tls.set_min_proto_version(Some(SslVersion::TLS1_3))?;
    tls.set_certificate(&me.cert)?;
    tls.set_private_key(&me.key)?;
    // No CA signs either certificate: the app's is checked against the
    // paired list afterwards, or by the user comparing the code.
    tls.set_verify_callback(SslVerifyMode::PEER, |_, _| true);

    let mut config = tls.build().configure()?;
    config.set_verify_hostname(false);
    config.set_use_server_name_indication(false);

    connect_patiently(config.into_ssl("screenlet")?, stream)
}

/// The stream times out on reads, so the handshake comes back WouldBlock until it is done.
fn connect_patiently(ssl: Ssl, stream: Box<dyn Stream>) -> Result<SslStream<Box<dyn Stream>>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut attempt = ssl.connect(stream);

    loop {
        match attempt {
            Ok(tls) => return Ok(tls),
            Err(HandshakeError::WouldBlock(mid)) if Instant::now() < deadline => attempt = mid.handshake(),
            Err(HandshakeError::Failure(mid)) => return Err(format!("TLS: {}", mid.error()).into()),
            Err(HandshakeError::WouldBlock(mid)) => return Err(format!("TLS: {}", mid.error()).into()),
            Err(HandshakeError::SetupFailure(e)) => return Err(format!("TLS: {e}").into()),
        }
    }
}

fn timed_out(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}
