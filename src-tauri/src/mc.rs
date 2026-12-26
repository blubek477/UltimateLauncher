use crate::auth::Account;
use anyhow::{anyhow, bail, Result};
use futures::{stream, StreamExt, TryStreamExt};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const JAVA: &str = "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";
type Job = (String, PathBuf, String);

async fn get(c: &reqwest::Client, u: &str) -> Result<Value> { Ok(c.get(u).send().await?.error_for_status()?.json().await?) }
fn s(v: &Value) -> Result<&str> { v.as_str().ok_or_else(|| anyhow!("uszkodzone metadane")) }
fn hash(b: &[u8]) -> String { Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect() }
fn job(v: &Value, path: PathBuf) -> Result<Job> { Ok((s(&v["url"])?.into(), path, s(&v["sha1"])?.into())) }

// Obsługiwane: wydania od 1.19 (nowy format bibliotek natywnych).
pub async fn versions(c: &reqwest::Client) -> Result<Vec<String>> {
    let m = get(c, MANIFEST).await?;
    let mut out = vec![];
    for v in m["versions"].as_array().into_iter().flatten().filter(|v| v["type"] == "release") {
        out.push(s(&v["id"])?.to_string());
        if v["id"] == "1.19" { break }
    }
    Ok(out)
}
async fn download(app: &AppHandle, c: &reqwest::Client, jobs: Vec<Job>, label: &str) -> Result<()> {
    let total = jobs.len();
    let mut done = 0;
    let mut st = stream::iter(jobs.into_iter().map(|(url, path, sum)| async move {
        if let Ok(b) = tokio::fs::read(&path).await { if hash(&b) == sum { return Ok(()) } }
        let b = c.get(&url).send().await?.error_for_status()?.bytes().await?;
        if hash(&b) != sum { bail!("zła suma kontrolna: {url}") }
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        tokio::fs::write(&path, &b).await?;
        Ok::<_, anyhow::Error>(())
    })).buffer_unordered(6);
    while st.try_next().await?.is_some() {
        done += 1;
        if done % 10 == 0 || done == total { let _ = app.emit("progress", (label, done, total)); }
    }
    Ok(())
}
fn allowed(rules: &Value) -> bool {
    let Some(rules) = rules.as_array() else { return true };
    let mut ok = false;
    for r in rules {
        let os = r["os"]["name"].as_str().map_or(true, |n| n == "windows") && r["os"]["arch"].as_str().map_or(true, |a| a != "x86");
        if os && r.get("features").is_none() { ok = r["action"] == "allow"; }
    }
    ok
}
fn args(v: &Value, out: &mut Vec<String>) {
    for a in v.as_array().into_iter().flatten() {
        if let Some(x) = a.as_str() { out.push(x.into()) }
        else if allowed(&a["rules"]) {
            match &a["value"] { Value::String(x) => out.push(x.clone()), Value::Array(l) => out.extend(l.iter().filter_map(|x| x.as_str().map(String::from))), _ => {} }
        }
    }
}

pub async fn play(app: &AppHandle, c: &reqwest::Client, root: &Path, id: &str, ram: u32, a: &Account, server: Option<String>) -> Result<()> {
    let m = get(c, MANIFEST).await?;
    let entry = m["versions"].as_array().and_then(|l| l.iter().find(|v| v["id"] == id)).ok_or_else(|| anyhow!("nieznana wersja"))?;
    let v = get(c, s(&entry["url"])?).await?;
    let libs = root.join("libraries");
    let jar = root.join(format!("versions/{id}/{id}.jar"));
    let mut jobs = vec![job(&v["downloads"]["client"], jar.clone())?];
    let mut cp = vec![];
    for l in v["libraries"].as_array().into_iter().flatten().filter(|l| allowed(&l["rules"])) {
        let art = &l["downloads"]["artifact"];
        if art.is_null() { continue }
        let p = libs.join(s(&art["path"])?);
        cp.push(p.to_string_lossy().into_owned());
        jobs.push(job(art, p)?);
    }
    cp.push(jar.to_string_lossy().into_owned());
    download(app, c, jobs, "Biblioteki").await?;

    let assets = root.join("assets");
    let index_id = s(&v["assetIndex"]["id"])?;
    let index_path = assets.join(format!("indexes/{index_id}.json"));
    download(app, c, vec![job(&v["assetIndex"], index_path.clone())?], "Indeks").await?;
    let index: Value = serde_json::from_slice(&tokio::fs::read(index_path).await?)?;
    let mut jobs = vec![];
    for o in index["objects"].as_object().into_iter().flat_map(|o| o.values()) {
        let h = s(&o["hash"])?;
        jobs.push((format!("https://resources.download.minecraft.net/{}/{h}", &h[..2]), assets.join(format!("objects/{}/{h}", &h[..2])), h.to_string()));
    }
    download(app, c, jobs, "Zasoby").await?;

    let component = s(&v["javaVersion"]["component"])?;
    let java_dir = root.join("java").join(component);
    let all = get(c, JAVA).await?;
    let files = get(c, s(&all["windows-x64"][component][0]["manifest"]["url"])?).await?;
    let mut jobs = vec![];
    for (name, f) in files["files"].as_object().into_iter().flatten() {
        if f["type"] == "file" { jobs.push(job(&f["downloads"]["raw"], java_dir.join(name))?); }
    }
    download(app, c, jobs, "Java").await?;

    let game = root.join("instances").join(id);
    let natives = game.join("natives");
    tokio::fs::create_dir_all(&natives).await?;
    let mut list = vec![format!("-Xmx{ram}M")];
    args(&v["arguments"]["jvm"], &mut list);
    list.push(s(&v["mainClass"])?.into());
    args(&v["arguments"]["game"], &mut list);
    if let Some(addr) = server {
        // Quick Play istnieje od 1.20; starsze wersje używają --server.
        if id.starts_with("1.19") {
            let (h, p) = addr.split_once(':').unwrap_or((&addr, "25565"));
            list.extend(["--server".into(), h.into(), "--port".into(), p.into()]);
        } else { list.extend(["--quickPlayMultiplayer".into(), addr]); }
    }
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let vars = [("auth_player_name", a.name.clone()), ("auth_uuid", a.uuid.clone()), ("auth_access_token", a.token.clone()),
        ("user_type", a.kind.into()), ("version_name", id.into()), ("version_type", "release".into()),
        ("game_directory", path(&game)), ("assets_root", path(&assets)), ("assets_index_name", index_id.into()),
        ("natives_directory", path(&natives)), ("library_directory", path(&libs)), ("classpath", cp.join(";")),
        ("classpath_separator", ";".into()), ("launcher_name", "UltimateLauncher".into()), ("launcher_version", "0.1".into()),
        ("clientid", String::new()), ("auth_xuid", String::new())];
    for x in list.iter_mut() { for (k, val) in &vars { *x = x.replace(&format!("${{{k}}}"), val); } }
    let log = std::fs::File::create(game.join("launcher.log"))?;
    std::process::Command::new(java_dir.join("bin/javaw.exe")).args(list).current_dir(&game).stdout(log.try_clone()?).stderr(log).spawn()?;
    Ok(())
}
