use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone)]
pub struct Account { pub name: String, pub uuid: String, pub token: String, pub kind: &'static str }
#[derive(Serialize, Deserialize)]
pub struct Device { pub device_code: String, pub user_code: String, pub verification_uri: String, pub interval: u64, pub expires_in: u64 }
const MS: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";

pub fn offline(name: &str) -> Account {
    let mut h = md5::compute(format!("OfflinePlayer:{name}")).0;
    h[6] = h[6] & 0x0f | 0x30; h[8] = h[8] & 0x3f | 0x80;
    Account { name: name.into(), uuid: h.iter().map(|b| format!("{b:02x}")).collect(), token: "0".into(), kind: "legacy" }
}
pub async fn start(c: &reqwest::Client, id: &str) -> Result<Device> {
    Ok(c.post(format!("{MS}/devicecode")).form(&[("client_id", id), ("scope", "XboxLive.signin offline_access")]).send().await?.error_for_status()?.json().await?)
}
async fn post(c: &reqwest::Client, url: &str, body: Value) -> Result<Value> {
    let r = c.post(url).header("Accept", "application/json").json(&body).send().await?;
    if !r.status().is_success() { bail!("{url}: HTTP {}", r.status()) }
    Ok(r.json().await?)
}
fn text<'a>(v: &'a Value, p: &str) -> Result<&'a str> { v.pointer(p).and_then(Value::as_str).ok_or_else(|| anyhow!("brak pola {p}")) }

pub async fn finish(c: &reqwest::Client, id: &str, d: &Device) -> Result<Account> {
    let mut waited = 0;
    let ms = loop {
        tokio::time::sleep(std::time::Duration::from_secs(d.interval + 1)).await;
        waited += d.interval + 1;
        let v: Value = c.post(format!("{MS}/token")).form(&[("client_id", id), ("device_code", &d.device_code), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code")]).send().await?.json().await?;
        if let Some(t) = v["access_token"].as_str() { break t.to_string() }
        if v["error"] != "authorization_pending" || waited > d.expires_in { bail!("Logowanie przerwane: {}", v["error"]) }
    };
    let xbl = post(c, "https://user.auth.xboxlive.com/user/authenticate", json!({"Properties":{"AuthMethod":"RPS","SiteName":"user.auth.xboxlive.com","RpsTicket":format!("d={ms}")},"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT"})).await?;
    let xsts = post(c, "https://xsts.auth.xboxlive.com/xsts/authorize", json!({"Properties":{"SandboxId":"RETAIL","UserTokens":[text(&xbl, "/Token")?]},"RelyingParty":"rp://api.minecraftservices.com/","TokenType":"JWT"})).await?;
    let mc = post(c, "https://api.minecraftservices.com/authentication/login_with_xbox", json!({"identityToken":format!("XBL3.0 x={};{}", text(&xsts, "/DisplayClaims/xui/0/uhs")?, text(&xsts, "/Token")?)})).await?;
    let token = text(&mc, "/access_token")?.to_string();
    let p = c.get("https://api.minecraftservices.com/minecraft/profile").bearer_auth(&token).send().await?;
    if !p.status().is_success() { bail!("To konto nie ma Minecraft: Java Edition.") }
    let p: Value = p.json().await?;
    Ok(Account { name: text(&p, "/name")?.into(), uuid: text(&p, "/id")?.into(), token, kind: "msa" })
}
