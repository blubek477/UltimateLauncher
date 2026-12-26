use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::time::{Duration, Instant};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpStream};

const PINNED: (&str, &str) = ("ZonePVP", "zonepvp.aternos.me");
#[derive(Serialize)]
pub struct Server { id: Option<i64>, name: String, address: String, pinned: bool }
#[derive(Serialize)]
pub struct Status { ping: u128, online: i64, max: i64, version: String }

// ZonePVP nie trafia do bazy, więc nie da się go usunąć ani edytować.
pub fn list(db: &Connection) -> Result<Vec<Server>> {
    let mut out = vec![Server { id: None, name: PINNED.0.into(), address: PINNED.1.into(), pinned: true }];
    let mut q = db.prepare("SELECT id,name,address FROM servers ORDER BY id")?;
    for r in q.query_map([], |r| Ok(Server { id: r.get(0)?, name: r.get(1)?, address: r.get(2)?, pinned: false }))? { out.push(r?) }
    Ok(out)
}
pub fn save(db: &Connection, id: Option<i64>, name: &str, address: &str) -> Result<()> {
    if name.trim().is_empty() || address.trim().is_empty() || address.contains(char::is_whitespace) { bail!("Podaj nazwę i adres") }
    match id {
        Some(i) => db.execute("UPDATE servers SET name=?1,address=?2 WHERE id=?3", params![name, address, i])?,
        None => db.execute("INSERT INTO servers(name,address) VALUES(?1,?2)", params![name, address])?,
    };
    Ok(())
}
fn varint(out: &mut Vec<u8>, mut n: u32) { loop { let b = (n & 127) as u8; n >>= 7; out.push(if n > 0 { b | 128 } else { b }); if n == 0 { break } } }
async fn read_varint(s: &mut TcpStream) -> Result<usize> {
    let mut n = 0;
    for i in 0..5 { let b = s.read_u8().await?; n |= ((b & 127) as usize) << (7 * i); if b < 128 { return Ok(n) } }
    bail!("zła odpowiedź")
}
// Server List Ping (bez rekordów SRV).
pub async fn ping(address: &str) -> Result<Status> {
    let (host, port) = address.split_once(':').unwrap_or((address, "25565"));
    let port: u16 = port.parse()?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let t = Instant::now();
        let mut s = TcpStream::connect((host, port)).await?;
        let ping = t.elapsed().as_millis();
        let mut p = vec![0]; varint(&mut p, 767); varint(&mut p, host.len() as u32);
        p.extend(host.as_bytes()); p.extend(port.to_be_bytes()); p.push(1);
        let mut out = vec![]; varint(&mut out, p.len() as u32); out.extend(p); out.extend([1, 0]);
        s.write_all(&out).await?;
        read_varint(&mut s).await?; read_varint(&mut s).await?;
        let len = read_varint(&mut s).await?;
        if len > 1_000_000 { bail!("zbyt duża odpowiedź") }
        let mut b = vec![0; len]; s.read_exact(&mut b).await?;
        let v: serde_json::Value = serde_json::from_slice(&b)?;
        Ok(Status { ping, online: v["players"]["online"].as_i64().unwrap_or(0), max: v["players"]["max"].as_i64().unwrap_or(0), version: v["version"]["name"].as_str().unwrap_or("?").into() })
    }).await?
}
