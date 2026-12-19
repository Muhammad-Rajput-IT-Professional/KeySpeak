use crate::{
    models::{Voice, WordBoundary},
    speech::{check_cancel, chunk},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use std::{
    io::ErrorKind,
    net::{TcpStream, ToSocketAddrs},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use tungstenite::{
    Message, WebSocket, client::IntoClientRequest, http::HeaderValue, stream::MaybeTlsStream,
};

const HOST: &str = "speech.platform.bing.com";
const BASE: &str = "speech.platform.bing.com/consumer/speech/synthesize/readaloud";
const VERSION: &str = "2-143.0.3650.75";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0";
const CLIENT_ID: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";

#[derive(Default)]
pub(crate) struct Edge {
    skew_seconds: i64,
}

impl Edge {
    fn query(&self) -> String {
        format!(
            "TrustedClientToken={CLIENT_ID}&Sec-MS-GEC={}&Sec-MS-GEC-Version={VERSION}",
            token(Utc::now().timestamp() + self.skew_seconds)
        )
    }

    fn update_clock(&mut self, date: Option<&str>) {
        if let Some(time) = date.and_then(|d| DateTime::parse_from_rfc2822(d).ok()) {
            self.skew_seconds = time.timestamp() - Utc::now().timestamp();
        }
    }

    pub fn voices(&mut self) -> Result<Vec<Voice>> {
        let agent = ureq::AgentBuilder::new()
            .tls_connector(std::sync::Arc::new(native_tls::TlsConnector::new()?))
            .timeout(Duration::from_secs(20))
            .build();
        let mut last_error = None;
        for _ in 0..3 {
            let response = agent
                .get(&format!("https://{BASE}/voices/list?{}", self.query()))
                .set("User-Agent", USER_AGENT)
                .set(
                    "Cookie",
                    &format!("muid={};", uuid::Uuid::new_v4().simple()),
                )
                .call();
            match response {
                Ok(response) => {
                    self.update_clock(response.header("Date"));
                    let json: serde_json::Value =
                        serde_json::from_reader(response.into_reader().take(8 * 1024 * 1024))?;
                    let array = json.as_array().context("Invalid cloud voice catalog")?;
                    let result: Result<Vec<_>> = array
                        .iter()
                        .map(|v| {
                            Ok(Voice {
                                id: v["ShortName"]
                                    .as_str()
                                    .context("Voice is missing ShortName")?
                                    .into(),
                                name: v["FriendlyName"]
                                    .as_str()
                                    .context("Voice is missing FriendlyName")?
                                    .into(),
                                engine: "cloud".into(),
                                gender: v["Gender"].as_str().unwrap_or("").into(),
                                locale: v["Locale"]
                                    .as_str()
                                    .context("Voice is missing Locale")?
                                    .into(),
                                speaker: 0,
                            })
                        })
                        .collect();
                    let result = result?;
                    ensure!(!result.is_empty(), "Empty cloud voice catalog");
                    return Ok(result);
                }
                Err(ureq::Error::Status(_, response)) => {
                    self.update_clock(response.header("Date"));
                    last_error = Some(anyhow::anyhow!(
                        "Cloud voice catalog returned HTTP {}",
                        response.status()
                    ));
                }
                Err(error) => {
                    last_error = Some(error.into());
                    break;
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Cloud voice catalog unavailable")))
    }

    fn connect(
        &mut self,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<WebSocket<MaybeTlsStream<TcpStream>>> {
        let mut last_error = None;
        for attempt in 0..3 {
            check_deadline(cancel, deadline)?;
            let mut request = format!(
                "wss://{BASE}/edge/v1?{}&ConnectionId={}",
                self.query(),
                uuid::Uuid::new_v4().simple()
            )
            .into_client_request()?;
            for (name, value) in [
                ("User-Agent", USER_AGENT.to_owned()),
                (
                    "Origin",
                    "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold".into(),
                ),
                ("Accept-Language", "en-US,en;q=0.9".into()),
                ("Cookie", format!("muid={};", uuid::Uuid::new_v4().simple())),
                ("Cache-Control", "no-cache".into()),
            ] {
                request.headers_mut().insert(
                    tungstenite::http::header::HeaderName::from_bytes(name.as_bytes())?,
                    HeaderValue::from_str(&value)?,
                );
            }
            let mut connected = None;
            for address in (HOST, 443).to_socket_addrs()? {
                check_deadline(cancel, deadline)?;
                match TcpStream::connect_timeout(
                    &address,
                    Duration::from_secs(5).min(deadline.saturating_duration_since(Instant::now())),
                ) {
                    Ok(stream) => {
                        connected = Some(stream);
                        break;
                    }
                    Err(error) => last_error = Some(error.into()),
                }
            }
            let Some(stream) = connected else { continue };
            let timeout =
                Duration::from_secs(10).min(deadline.saturating_duration_since(Instant::now()));
            stream.set_read_timeout(Some(timeout))?;
            stream.set_write_timeout(Some(timeout))?;
            let config = tungstenite::protocol::WebSocketConfig::default()
                .max_message_size(Some(8 * 1024 * 1024))
                .max_frame_size(Some(8 * 1024 * 1024));
            match tungstenite::client_tls_with_config(request, stream, Some(config), None) {
                Ok((mut socket, response)) => {
                    self.update_clock(response.headers().get("Date").and_then(|v| v.to_str().ok()));
                    let stream = match socket.get_mut() {
                        MaybeTlsStream::Plain(s) => s,
                        MaybeTlsStream::NativeTls(s) => s.get_mut(),
                        _ => bail!("Unsupported cloud TLS transport"),
                    };
                    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
                    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                    return Ok(socket);
                }
                Err(error) => {
                    if let tungstenite::HandshakeError::Failure(tungstenite::Error::Http(
                        response,
                    )) = &error
                    {
                        self.update_clock(
                            response.headers().get("Date").and_then(|v| v.to_str().ok()),
                        );
                    }
                    last_error = Some(anyhow::anyhow!("{error}"));
                }
            }
            if attempt < 2 {
                for _ in 0..5 {
                    check_deadline(cancel, deadline)?;
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Unable to connect to cloud speech")))
    }

    pub fn synthesize(
        &mut self,
        text: &str,
        voice: &str,
        speed: f64,
        pitch: i32,
        volume: i32,
        cancel: &AtomicBool,
    ) -> Result<(Vec<u8>, Vec<WordBoundary>)> {
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut audio = Vec::new();
        let mut boundaries = Vec::new();
        for part in chunk(text, 1200) {
            check_deadline(cancel, deadline)?;
            let offset = audio.len() as f64 * 8.0 / 48.0;
            let before = audio.len();
            let mut socket = self.connect(cancel, deadline)?;
            let timestamp = Utc::now()
                .format("%a %b %d %Y %H:%M:%S GMT+0000 (Coordinated Universal Time)")
                .to_string();
            let config = r#"{"context":{"synthesis":{"audio":{"metadataoptions":{"sentenceBoundaryEnabled":"false","wordBoundaryEnabled":"true"},"outputFormat":"audio-24khz-48kbitrate-mono-mp3"}}}}"#;
            socket.send(Message::Text(format!("X-Timestamp:{timestamp}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{config}\r\n").into()))?;
            let parts: Vec<_> = voice.splitn(3, '-').collect();
            let name = if parts.len() == 3 {
                format!(
                    "Microsoft Server Speech Text to Speech Voice ({}-{}, {})",
                    parts[0], parts[1], parts[2]
                )
            } else {
                voice.to_owned()
            };
            let clean: String = part
                .chars()
                .map(|c| {
                    if c < ' ' && !matches!(c, '\t' | '\n' | '\r') {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            let rate = ((speed - 1.0) * 100.0).round_ties_even() as i32;
            let ssml = format!(
                "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'><voice name='{}'><prosody pitch='{pitch:+}Hz' rate='{rate:+}%' volume='{volume:+}%'>{}</prosody></voice></speak>",
                xml_escape(&name),
                xml_escape(&clean)
            );
            socket.send(Message::Text(format!("X-RequestId:{}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{timestamp}Z\r\nPath:ssml\r\n\r\n{ssml}", uuid::Uuid::new_v4().simple()).into()))?;
            let mut ended = false;
            loop {
                check_deadline(cancel, deadline)?;
                match socket.read() {
                    Ok(Message::Binary(bytes)) => append_audio(&bytes, &mut audio)?,
                    Ok(Message::Text(content)) => {
                        let Some((headers, body)) = content.split_once("\r\n\r\n") else {
                            continue;
                        };
                        if header_path(headers, "turn.end") {
                            ended = true;
                            break;
                        }
                        if header_path(headers, "audio.metadata") {
                            parse_metadata(body, offset, &mut boundaries)?;
                        }
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(error))
                        if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                }
                ensure!(
                    audio.len() <= 256 * 1024 * 1024,
                    "Cloud speech response exceeds safety limit"
                );
            }
            // Dropping the socket closes the TCP connection without a blocking close handshake.
            ensure!(
                ended && audio.len() > before,
                "The cloud speech service did not return complete audio"
            );
        }
        Ok((audio, boundaries))
    }
}

use std::io::Read;

fn check_deadline(cancel: &AtomicBool, deadline: Instant) -> Result<()> {
    check_cancel(cancel)?;
    ensure!(
        Instant::now() < deadline,
        "Cloud speech timed out after 45 seconds"
    );
    Ok(())
}

fn header_path(headers: &str, path: &str) -> bool {
    headers.lines().any(|line| {
        line.split_once(':').is_some_and(|(key, value)| {
            key.eq_ignore_ascii_case("Path") && value.trim().eq_ignore_ascii_case(path)
        })
    })
}

fn append_audio(bytes: &[u8], audio: &mut Vec<u8>) -> Result<()> {
    ensure!(bytes.len() >= 2, "Invalid speech audio frame");
    let size = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
    ensure!(size + 2 <= bytes.len(), "Invalid speech audio frame");
    let header = std::str::from_utf8(&bytes[2..size + 2])?;
    if header_path(header, "audio") && header.to_ascii_lowercase().contains("audio/mpeg") {
        audio.extend_from_slice(&bytes[size + 2..]);
    }
    Ok(())
}

fn parse_metadata(body: &str, offset: f64, output: &mut Vec<WordBoundary>) -> Result<()> {
    let json: serde_json::Value = serde_json::from_str(body)?;
    for item in json["Metadata"]
        .as_array()
        .context("Missing speech metadata")?
    {
        if item["Type"].as_str() != Some("WordBoundary") {
            continue;
        }
        let data = &item["Data"];
        let start = data["Offset"].as_f64().context("Invalid speech offset")? / 10_000.0;
        let duration = data["Duration"]
            .as_f64()
            .context("Invalid speech duration")?
            / 10_000.0;
        ensure!(start >= 0.0 && duration >= 0.0, "Invalid speech timing");
        output.push(WordBoundary {
            word: html_escape::decode_html_entities(
                data["text"]["Text"]
                    .as_str()
                    .context("Missing speech word")?,
            )
            .into_owned(),
            offset_ms: offset + start,
            duration_ms: duration,
        });
    }
    Ok(())
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&apos;")
        .replace('"', "&quot;")
}

// Adapted EXACTLY from native/Speakaloud.Core/EdgeToken.cs, itself adapted
// from AtmoOmen/EdgeTTS Network/SecMSGECHash.cs (Sec-MS-GEC v2).
// https://github.com/AtmoOmen/EdgeTTS
//
// MIT License
// Copyright (c) 2026 AtmoOmen
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

const INITIAL: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];
const SEED: [u32; 8] = [
    0xFD9FBEA2, 0x91243CE7, 0xBE499094, 0xCD2E1E0A, 0x6C006F49, 0x04BD35AB, 0xFEB0A7E4, 0x03EFFBD2,
];
const SCHEDULE: [u32; 14] = [
    0xEB24BF9E, 0x1558691F, 0xA0C09EE2, 0x0CFA32BA, 0xA622EE8C, 0xD1DD9491, 0xC0DD25A0, 0xF9E70AB6,
    0xF0C31573, 0x7058CE4E, 0x7188E606, 0x00E5AB33, 0xD258B060, 0x72766564,
];
const K: [u32; 64] = [
    0x428A2F98, 0x71374491, 0xB5C0FBCF, 0xE9B5DBA5, 0x3956C25B, 0x59F111F1, 0x923F82A4, 0xAB1C5ED5,
    0xD807AA98, 0x12835B01, 0x243185BE, 0x550C7DC3, 0x72BE5D74, 0x80DEB1FE, 0x9BDC06A7, 0xC19BF174,
    0xE49B69C1, 0xEFBE4786, 0x0FC19DC6, 0x240CA1CC, 0x2DE92C6F, 0x4A7484AA, 0x5CB0A9DC, 0x76F988DA,
    0x983E5152, 0xA831C66D, 0xB00327C8, 0xBF597FC7, 0xC6E00BF3, 0xD5A79147, 0x06CA6351, 0x14292967,
    0x27B70A85, 0x2E1B2138, 0x4D2C6DFC, 0x53380D13, 0x650A7354, 0x766A0ABB, 0x81C2C92E, 0x92722C85,
    0xA2BFE8A1, 0xA81A664B, 0xC24B8B70, 0xC76C51A3, 0xD192E819, 0xD6990624, 0xF40E3585, 0x106AA070,
    0x19A4C116, 0x1E376C08, 0x2748774C, 0x34B0BCB5, 0x391C0CB3, 0x4ED8AA4A, 0x5B9CCA4F, 0x682E6FF3,
    0x748F82EE, 0x78A5636F, 0x84C87814, 0x8CC70208, 0x90BEFFFA, 0xA4506CEB, 0xBEF9A3F7, 0xC67178F2,
];
const COEFFICIENTS: [(u32, u32); 14] = [
    (0xE82E91B1, 0xB32700D0),
    (0x44DE24C6, 0x88DFF51D),
    (0x3BEB65BC, 0x29514038),
    (0xC89C5933, 0xB328CBDF),
    (0x8D1EC211, 0xD405B4D5),
    (0x314EF5D5, 0x26E55F3C),
    (0xE92491B1, 0x607801C6),
    (0xF0A5B9D5, 0x82B2C1FB),
    (0x06064CF3, 0xFA51A3DA),
    (0xDA79FA60, 0x207CC464),
    (0xBED20560, 0x3C3C74F3),
    (0x89F9C9F8, 0xD2D14B61),
    (0x35FA38C6, 0xBB04A2C1),
    (0xCB49E3C6, 0xC5626167),
];

pub fn token(unix_seconds: i64) -> String {
    let mut ticks = (unix_seconds + 11_644_473_600) as u64 * 10_000_000;
    ticks -= ticks % 3_000_000_000;
    let data = format!("{ticks}{CLIENT_ID}").into_bytes();
    let digest = digest(&data);
    let (a, b) = cs64(&data, &digest);
    let mut prefix = [0; 8];
    prefix[..4].copy_from_slice(&a.to_le_bytes());
    prefix[4..].copy_from_slice(&b.to_le_bytes());
    format!(
        "{}-{}",
        hex::encode_upper(prefix),
        hex::encode_upper(digest)
    )
}

fn small0(x: u32) -> u32 {
    x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3)
}
fn small1(x: u32) -> u32 {
    x.rotate_right(17) ^ x.rotate_right(19) ^ (x >> 10)
}
fn expand(words: &mut [u32; 64], first: usize) {
    for i in first..64 {
        words[i] = small1(words[i - 2])
            .wrapping_add(words[i - 7])
            .wrapping_add(small0(words[i - 15]))
            .wrapping_add(words[i - 16]);
    }
}

fn rounds(state: [u32; 8], words: &[u32; 64], first: usize) -> [u32; 8] {
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
    for i in first..64 {
        let t1 = h
            .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
            .wrapping_add(g ^ (e & (f ^ g)))
            .wrapping_add(if first == 14 && i == 14 {
                0xC9DC06A7
            } else {
                K[i]
            })
            .wrapping_add(words[i]);
        let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
            .wrapping_add((a & b) | (c & (a | b)));
        (a, b, c, d, e, f, g, h) = (t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g);
    }
    [a, b, c, d, e, f, g, h]
}

fn digest(data: &[u8]) -> [u8; 32] {
    let mut words = [0u32; 64];
    words[14] = ((data[0] as u32) << 16) | ((data[1] as u32) << 8) | data[2] as u32;
    words[15] = u32::from_be_bytes(data[3..7].try_into().unwrap());
    for i in 16..30 {
        let sigma = small1(words[i - 2]) ^ if i == 16 { 0x000B92C0 } else { 0 };
        words[i] = SCHEDULE[i - 16]
            .wrapping_add(sigma)
            .wrapping_add(if i >= 21 { words[i - 7] } else { 0 })
            .wrapping_add(if i == 29 {
                small0(words[i - 15]) ^ 0x059C0B80
            } else {
                0
            });
    }
    words[30] = small1(words[28])
        .wrapping_add(words[23])
        .wrapping_add(small0(words[15]))
        .wrapping_add(words[14])
        .wrapping_add(0xC9DC06A7)
        .wrapping_sub(K[14]);
    expand(&mut words, 31);
    let mut state = rounds(SEED, &words, 14);
    for i in 0..8 {
        state[i] = state[i].wrapping_add(INITIAL[i]);
    }
    let total = 57 + data.len();
    let padding = (55 + 64 - total % 64) % 64;
    let mut padded = vec![0; data.len() - 7 + 1 + padding + 8];
    padded[..data.len() - 7].copy_from_slice(&data[7..]);
    padded[data.len() - 7] = 0x80;
    let len = padded.len();
    padded[len - 8..].copy_from_slice(&((total as u64) * 8).to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        for i in 0..16 {
            words[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        expand(&mut words, 16);
        let working = rounds(state, &words, 0);
        for i in 0..8 {
            state[i] = state[i].wrapping_add(working[i]);
        }
    }
    let mut result = [0; 32];
    for i in 0..8 {
        result[i * 4..i * 4 + 4].copy_from_slice(&state[i].to_be_bytes());
    }
    result
}

fn cs64(data: &[u8], digest: &[u8; 32]) -> (u32, u32) {
    let keys = [
        u32::from_le_bytes(digest[..4].try_into().unwrap()) | 1,
        u32::from_le_bytes(digest[4..8].try_into().unwrap()) | 1,
    ];
    let factors = keys.map(|k| k.wrapping_mul(0x82893933));
    let mut prefixed = vec![0; (data.len() + 1).div_ceil(8) * 8];
    prefixed[1..data.len() + 1].copy_from_slice(data);
    let mut terms = Vec::new();
    let mut offsets = Vec::new();
    for (i, (coefficient, offset)) in COEFFICIENTS.iter().enumerate() {
        terms.push(coefficient.wrapping_mul(factors[i % 2]));
        offsets.push(*offset);
    }
    for (i, bytes) in prefixed.as_chunks::<4>().0.iter().enumerate() {
        let word = u32::from_le_bytes(*bytes);
        terms.push(word.wrapping_mul(keys[i % 2]).wrapping_add(if i == 0 {
            0xF2F90B1Au32.wrapping_mul(factors[0])
        } else {
            0
        }));
        offsets.push(
            word.rotate_left(16)
                .wrapping_mul(if i % 2 == 0 { 0xEF0569FB } else { 0xC31713DB })
                .wrapping_add(if i == 0 { 0x0B1A0000 } else { 0 }),
        );
    }
    let (mut swap_acc, mut swap_last, mut state, mut acc) = (0u32, 0u32, 0u32, 0u32);
    for i in (0..terms.len()).step_by(2) {
        let q = offsets[i]
            .wrapping_add(terms[i])
            .rotate_left(16)
            .wrapping_mul(0x76F50F34);
        swap_acc = swap_acc
            .wrapping_add(q.rotate_left(16).wrapping_mul(0xC3EFEA97))
            .wrapping_add(q);
        let q = offsets[i + 1]
            .wrapping_add(terms[i + 1])
            .rotate_left(16)
            .wrapping_mul(0x1881CE3C);
        swap_last = q.rotate_left(16).wrapping_mul(0x35BD1EC9).wrapping_add(q);
        swap_acc = swap_acc.wrapping_add(swap_last);
        state = state.wrapping_mul(keys[0]).wrapping_add(terms[i]);
        for factor in [0xCF98B111, 0x87085B9F, 0x12CEB96D, 0x257E1D83] {
            state = state.rotate_left(16).wrapping_mul(factor);
        }
        acc = acc.wrapping_add(state);
        let mut t = state.wrapping_mul(keys[1]).wrapping_add(terms[i + 1]);
        t = t.rotate_left(16).wrapping_mul(0xA27416F5);
        t = t.rotate_left(16).wrapping_mul(0xD38396FF);
        state = t
            .rotate_left(16)
            .wrapping_mul(0x7C932B89)
            .rotate_left(16)
            .wrapping_mul(0xBFA49F69);
        acc = acc.wrapping_add(state);
    }
    (swap_last ^ state, swap_acc ^ acc)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_v2_reference_tokens() {
        assert_eq!(
            token(1700000000),
            "2CD23A2CA0B2595A-F3C846C370E05F9CC83ACC5F995C5F5D87A4D0F14CE8936A0F902E64099E38A2"
        );
        assert_eq!(
            token(1700000100),
            "0919602B5750900A-EC9DD394F23CB5635CF62A0E8E24136DCD32B26D10C543B10082E482D7516397"
        );
    }
    #[test]
    fn real_metadata_and_binary_frame_validation() -> Result<()> {
        let mut words = Vec::new();
        parse_metadata(
            r#"{"Metadata":[{"Type":"SentenceBoundary","Data":{}},{"Type":"WordBoundary","Data":{"Offset":2500000,"Duration":1500000,"text":{"Text":"A&amp;B"}}}]}"#,
            1000.0,
            &mut words,
        )?;
        assert_eq!(words[0].word, "A&B");
        assert_eq!(words[0].offset_ms, 1250.0);
        assert_eq!(words[0].duration_ms, 150.0);
        assert!(append_audio(&[0, 40, 0], &mut Vec::new()).is_err());
        let header = b"Path:audio\r\nContent-Type:audio/mpeg\r\n";
        let mut frame = (header.len() as u16).to_be_bytes().to_vec();
        frame.extend_from_slice(header);
        frame.extend_from_slice(b"mp3");
        let mut audio = Vec::new();
        append_audio(&frame, &mut audio)?;
        assert_eq!(&audio, b"mp3");
        Ok(())
    }
}
