#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod auth; mod mc; mod servers;
use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager, State};

pub struct App { db: Mutex<rusqlite::Connection>, dir: PathBuf, http: reqwest::Client, account: Mutex<Option<auth::Account>> }
type R<T> = Result<T, String>;
fn e(x: impl std::fmt::Display) -> String { x.to_string() }

#[tauri::command]
async fn login_start(s: State<'_, App>, client_id: String) -> R<auth::Device> { auth::start(&s.http, &client_id).await.map_err(e) }
#[tauri::command]
async fn login_finish(s: State<'_, App>, client_id: String, device: auth::Device) -> R<String> {
    let a = auth::finish(&s.http, &client_id, &device).await.map_err(e)?;
    let name = a.name.clone();
    *s.account.lock().unwrap() = Some(a);
    Ok(name)
}
#[tauri::command]
async fn versions(s: State<'_, App>) -> R<Vec<String>> { mc::versions(&s.http).await.map_err(e) }
#[tauri::command]
async fn play(app: AppHandle, s: State<'_, App>, version: String, ram: u32, offline_name: String, server: Option<String>) -> R<()> {
    let mut a = s.account.lock().unwrap().clone().ok_or("Najpierw zaloguj konto Microsoft z grą Minecraft.")?;
    // Tryb offline tylko po potwierdzeniu posiadania gry.
    if !offline_name.is_empty() {
        if offline_name.len() > 16 || !offline_name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err("Nick: do 16 znaków, litery, cyfry i _".into()); }
        a = auth::offline(&offline_name);
    }
    mc::play(&app, &s.http, &s.dir, &version, ram.clamp(1024, 16384), &a, server).await.map_err(e)
}
#[tauri::command]
fn server_list(s: State<'_, App>) -> R<Vec<servers::Server>> { servers::list(&s.db.lock().unwrap()).map_err(e) }
#[tauri::command]
fn server_save(s: State<'_, App>, id: Option<i64>, name: String, address: String) -> R<()> { servers::save(&s.db.lock().unwrap(), id, &name, &address).map_err(e) }
#[tauri::command]
fn server_delete(s: State<'_, App>, id: i64) -> R<()> { s.db.lock().unwrap().execute("DELETE FROM servers WHERE id=?1", [id]).map(|_| ()).map_err(e) }
#[tauri::command]
async fn server_ping(address: String) -> R<servers::Status> { servers::ping(&address).await.map_err(e) }

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let db = rusqlite::Connection::open(dir.join("launcher.db"))?;
            db.execute("CREATE TABLE IF NOT EXISTS servers(id INTEGER PRIMARY KEY, name TEXT, address TEXT)", [])?;
            let http = reqwest::Client::builder().user_agent("UltimateLauncher/0.1").build()?;
            app.manage(App { db: Mutex::new(db), dir, http, account: Mutex::new(None) });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![login_start, login_finish, versions, play, server_list, server_save, server_delete, server_ping])
        .run(tauri::generate_context!())
        .expect("błąd uruchomienia");
}
