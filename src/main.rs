use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path as UrlPath, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    ffi::OsStr,
    fs, io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

const MAX_UPLOAD_SIZE: usize = 2_000 * 1024 * 1024;

#[derive(Debug)]
struct AppState {
    base_dir: PathBuf,
    users_file: PathBuf,
    settings_file: PathBuf,
    upload_folder: RwLock<PathBuf>,
    users: RwLock<HashMap<String, UserRecord>>,
    sessions: RwLock<HashMap<String, String>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct UserRecord {
    password_hash: String,
    approved: bool,
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

#[tokio::main]
async fn main() {
    let base_dir = env::current_dir().expect("failed to determine working directory");
    let settings_file = base_dir.join("settings.json");
    let users_file = base_dir.join("users.json");
    let upload_folder = load_settings(&settings_file)
        .get("upload_folder")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| base_dir.join("uploads"));

    fs::create_dir_all(&upload_folder).expect("failed to create upload directory");

    let state = Arc::new(AppState {
        base_dir,
        users: RwLock::new(load_users(&users_file).expect("failed to load users.json")),
        users_file,
        settings_file,
        upload_folder: RwLock::new(upload_folder),
        sessions: RwLock::new(HashMap::new()),
    });

    start_admin_cli(Arc::clone(&state));

    let router = Router::new()
        .route("/", get(root))
        .route("/ping", get(ping))
        .route("/signup", post(signup))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/verify", get(verify))
        .route("/files", get(list_files))
        .route("/download/{filename}", get(download_file))
        .route("/upload", post(upload))
        .route("/install", get(download_app))
        .with_state(state)
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_SIZE));

    println!("==================================================");
    println!("STORAGE CONNECT SERVER STARTING...");
    println!("==================================================");
    println!("[LOCAL]   Home Network Link: http://0.0.0.0:5000");
    println!("[USERS]   Sign up with a username and password; an admin must approve each account.");
    println!("[ADMIN]   Use 'pending' and 'approve <username>' in this console.");
    println!("==================================================");

    let addr = SocketAddr::from(([0, 0, 0, 0], 5000));
    let tcp = TcpListener::bind(addr)
        .await
        .expect("failed to bind listener");
    axum::serve(tcp, router).await.expect("server failed");
}

async fn root() -> Html<&'static str> {
    Html(include_str!("../templates/index.html"))
}

async fn ping() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "message": "StorageConnect Multi-User Server Running"
    }))
}

async fn signup(
    State(state): State<Arc<AppState>>,
    Json(credentials): Json<Credentials>,
) -> Response {
    let username = match normalize_username(&credentials.username) {
        Some(username) => username,
        None => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "Username must be 3-32 characters: letters, numbers, '.', '_' or '-'.",
            );
        }
    };
    if !(8..=128).contains(&credentials.password.len()) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Password must be between 8 and 128 bytes.",
        );
    }

    let password = credentials.password;
    let password_hash = match tokio::task::spawn_blocking(move || hash_password(&password)).await {
        Ok(Ok(hash)) => hash,
        Ok(Err(error)) => return internal_error(error),
        Err(error) => return internal_error(error),
    };

    let mut users = state.users.write().unwrap();
    if users.contains_key(&username) {
        return api_error(StatusCode::CONFLICT, "That username is already registered.");
    }
    users.insert(
        username.clone(),
        UserRecord {
            password_hash,
            approved: false,
        },
    );
    if let Err(error) = save_users(&state.users_file, &users) {
        users.remove(&username);
        return internal_error(error);
    }
    println!("[SIGNUP] Account '{username}' is waiting for admin approval.");
    (
        StatusCode::CREATED,
        Json(json!({
            "status": "pending",
            "message": "Account created. Wait for admin approval, then log in."
        })),
    )
        .into_response()
}

async fn login(
    State(state): State<Arc<AppState>>,
    Json(credentials): Json<Credentials>,
) -> Response {
    let username = match normalize_username(&credentials.username) {
        Some(username) => username,
        None => return api_error(StatusCode::UNAUTHORIZED, "Invalid username or password."),
    };
    let user = match state.users.read().unwrap().get(&username).cloned() {
        Some(user) => user,
        None => return api_error(StatusCode::UNAUTHORIZED, "Invalid username or password."),
    };
    let password = credentials.password;
    let password_hash = user.password_hash;
    let password_valid =
        match tokio::task::spawn_blocking(move || verify_password(&password, &password_hash)).await
        {
            Ok(valid) => valid,
            Err(error) => return internal_error(error),
        };
    if !password_valid {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid username or password.");
    }
    if !user.approved {
        return api_error(
            StatusCode::FORBIDDEN,
            "Your account is waiting for admin approval.",
        );
    }

    let token = SaltString::generate(&mut OsRng).to_string();
    state
        .sessions
        .write()
        .unwrap()
        .insert(token.clone(), username.clone());
    (
        StatusCode::OK,
        Json(json!({"token": token, "username": username})),
    )
        .into_response()
}

async fn verify(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    match authorize(&state, &headers) {
        Ok(username) => (
            StatusCode::OK,
            Json(json!({"status": "success", "username": username})),
        )
            .into_response(),
        Err(response) => response,
    }
}

async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let token = match bearer_token(&headers) {
        Some(token) => token.to_owned(),
        None => return api_error(StatusCode::UNAUTHORIZED, "Please log in."),
    };
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    state.sessions.write().unwrap().remove(&token);
    StatusCode::NO_CONTENT.into_response()
}

async fn list_files(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let username = match authorize(&state, &headers) {
        Ok(username) => username,
        Err(response) => return response,
    };
    let user_folder = match get_user_folder(&state, &username) {
        Ok(folder) => folder,
        Err(response) => return response,
    };

    let mut entries = match fs::read_dir(&user_folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return (StatusCode::OK, Json(json!([]))).into_response();
        }
        Err(error) => return internal_error(error),
    };
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return internal_error(error),
        };
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let stored_name = match path.file_name().and_then(OsStr::to_str) {
            Some(name) => name,
            None => continue,
        };
        let size = match fs::metadata(&path) {
            Ok(metadata) => metadata.len(),
            Err(error) => return internal_error(error),
        };
        files.push(json!({
            "name": stored_name,
            "size": size,
            "original_name": original_name(stored_name),
            "url": format!("/download/{stored_name}")
        }));
    }
    files.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["name"].as_str().unwrap_or_default())
    });
    (StatusCode::OK, Json(files)).into_response()
}

async fn download_file(
    State(state): State<Arc<AppState>>,
    UrlPath(filename): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    let username = match authorize(&state, &headers) {
        Ok(username) => username,
        Err(response) => return response,
    };
    let user_folder = match get_user_folder(&state, &username) {
        Ok(folder) => folder,
        Err(response) => return response,
    };
    if !valid_filename(&filename) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid filename"})),
        )
            .into_response();
    }
    let path = user_folder.join(&filename);
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mut response = bytes.into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            let disposition = format!("attachment; filename=\"{}\"", filename.replace('"', ""));
            if let Ok(value) = HeaderValue::from_str(&disposition) {
                response
                    .headers_mut()
                    .insert(header::CONTENT_DISPOSITION, value);
            }
            response
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "File not found"})),
        )
            .into_response(),
        Err(error) => internal_error(error),
    }
}

async fn upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let username = match authorize(&state, &headers) {
        Ok(username) => username,
        Err(response) => return response,
    };
    let user_folder = match get_user_folder(&state, &username) {
        Ok(folder) => folder,
        Err(response) => return response,
    };
    if let Err(error) = fs::create_dir_all(&user_folder) {
        return internal_error(error);
    }

    let mut uploaded_any = false;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": error.to_string()})),
                )
                    .into_response();
            }
        };
        if field.name() != Some("file") {
            continue;
        }
        let filename = match field
            .file_name()
            .and_then(|name| Path::new(name).file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
        {
            Some(name) => secure_filename(name),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": "The uploaded file must have a valid filename"})),
                )
                    .into_response();
            }
        };
        if filename.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "The uploaded file must have a valid filename"})),
            )
                .into_response();
        }

        let final_filename = match unique_filename(&user_folder, &filename) {
            Ok(name) => name,
            Err(error) => return internal_error(error),
        };
        let destination = user_folder.join(&final_filename);
        let mut output = match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .await
        {
            Ok(file) => file,
            Err(error) => return internal_error(error),
        };

        let mut field = field;
        loop {
            let chunk = match field.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(error) => {
                    drop(output);
                    let _ = tokio::fs::remove_file(&destination).await;
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": error.to_string()})),
                    )
                        .into_response();
                }
            };
            if let Err(error) = output.write_all(&chunk).await {
                drop(output);
                let _ = tokio::fs::remove_file(&destination).await;
                return internal_error(error);
            }
        }
        if let Err(error) = output.flush().await {
            drop(output);
            let _ = tokio::fs::remove_file(&destination).await;
            return internal_error(error);
        }
        uploaded_any = true;
        println!("[SUCCESS] Saved: {final_filename} for {username}");
    }

    if !uploaded_any {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "No file field was included in the upload"})),
        )
            .into_response();
    }
    (StatusCode::OK, Json(json!({"message": "Uploaded"}))).into_response()
}

async fn download_app(State(state): State<Arc<AppState>>) -> Response {
    let entries = match fs::read_dir(&state.base_dir) {
        Ok(entries) => entries,
        Err(error) => return internal_error(error),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("apk"))
        {
            match tokio::fs::read(&path).await {
                Ok(bytes) => {
                    let filename = path
                        .file_name()
                        .and_then(OsStr::to_str)
                        .unwrap_or("app.apk");
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    let mut response = bytes.into_response();
                    response.headers_mut().insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/vnd.android.package-archive"),
                    );
                    if let Ok(value) = HeaderValue::from_str(&disposition) {
                        response
                            .headers_mut()
                            .insert(header::CONTENT_DISPOSITION, value);
                    }
                    return response;
                }
                Err(error) => return internal_error(error),
            }
        }
    }
    (
        StatusCode::NOT_FOUND,
        Html("<h1>No APK found</h1><p>Please place an <b>.apk</b> file in the server folder</p>"),
    )
        .into_response()
}

fn authorize(state: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    let token = bearer_token(headers);
    let Some(token) = token else {
        return Err(api_error(StatusCode::UNAUTHORIZED, "Please log in."));
    };
    state
        .sessions
        .read()
        .unwrap()
        .get(token)
        .cloned()
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "Session expired. Please log in again.",
            )
        })
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty())
}

fn get_user_folder(state: &AppState, username: &str) -> Result<PathBuf, Response> {
    let upload_folder = state.upload_folder.read().unwrap().clone();
    Ok(upload_folder.join(username))
}

fn load_settings(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|contents| serde_json::from_str(&contents).ok())
        .unwrap_or_else(|| json!({}))
}

fn save_settings(path: &Path, settings: &Value) -> io::Result<()> {
    let contents = serde_json::to_string_pretty(settings)
        .map_err(|error| io::Error::new(io::ErrorKind::Other, error))?;
    fs::write(path, contents)
}

fn load_users(path: &Path) -> io::Result<HashMap<String, UserRecord>> {
    match fs::read_to_string(path) {
        Ok(contents) => serde_json::from_str(&contents)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(error) => Err(error),
    }
}

fn save_users(path: &Path, users: &HashMap<String, UserRecord>) -> io::Result<()> {
    let contents = serde_json::to_string_pretty(users)
        .map_err(|error| io::Error::new(io::ErrorKind::Other, error))?;
    fs::write(path, contents)
}

fn normalize_username(username: &str) -> Option<String> {
    let username = username.trim().to_ascii_lowercase();
    (3..=32)
        .contains(&username.len())
        .then_some(username.clone())
        .filter(|username| {
            username.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
            })
        })
}

fn hash_password(password: &str) -> Result<String, argon2::password_hash::Error> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
}

fn verify_password(password: &str, password_hash: &str) -> bool {
    PasswordHash::new(password_hash)
        .map(|hash| {
            Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .is_ok()
        })
        .unwrap_or(false)
}

fn valid_filename(filename: &str) -> bool {
    !filename.is_empty()
        && Path::new(filename).file_name().and_then(OsStr::to_str) == Some(filename)
        && !matches!(filename, "." | "..")
}

fn secure_filename(filename: &str) -> String {
    filename
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | ' ')
        })
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .replace(' ', "_")
}

fn original_name(filename: &str) -> String {
    if filename.contains('_') && filename.contains('.') {
        let base = filename
            .rsplit_once('_')
            .map(|(base, _)| base)
            .unwrap_or(filename);
        let extension = filename
            .rsplit_once('.')
            .map(|(_, extension)| extension)
            .unwrap_or("");
        return format!("{base}.{extension}");
    }
    if let Some((base, _)) = filename.rsplit_once('_') {
        return base.to_owned();
    }
    filename.to_owned()
}

fn unique_filename(folder: &Path, filename: &str) -> io::Result<String> {
    let mut final_filename = filename.to_owned();
    let mut counter = 1;
    while folder.join(&final_filename).exists() {
        if let Some((name, extension)) = filename.rsplit_once('.') {
            final_filename = format!("{name}_{counter}.{extension}");
        } else {
            final_filename = format!("{filename}_{counter}");
        }
        counter += 1;
    }
    Ok(final_filename)
}

fn internal_error(error: impl std::fmt::Display) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": error.to_string()})),
    )
        .into_response()
}

fn api_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

fn start_admin_cli(state: Arc<AppState>) {
    std::thread::spawn(move || {
        loop {
            println!(
                "\n[ADMIN] Available commands: 'pending', 'approve <username>', 'setdir <path>', 'q' to quit"
            );
            print!("[ADMIN] > ");
            use std::io::Write;
            let _ = std::io::stdout().flush();

            let mut input = String::new();
            if std::io::stdin().read_line(&mut input).is_err() {
                break;
            }
            if input.is_empty() {
                break;
            }
            let input = input.trim();
            if input.is_empty() {
                continue;
            }
            let mut parts = input.splitn(2, char::is_whitespace);
            let command = parts.next().unwrap_or("").to_lowercase();
            let argument = parts.next().map(str::trim).unwrap_or("");

            match command.as_str() {
                "q" => break,
                "pending" => {
                    let users = state.users.read().unwrap();
                    let pending: Vec<_> = users
                        .iter()
                        .filter(|(_, user)| !user.approved)
                        .map(|(username, _)| username.as_str())
                        .collect();
                    if pending.is_empty() {
                        println!("--- No accounts awaiting approval ---");
                    } else {
                        println!("--- ACCOUNTS AWAITING APPROVAL ---");
                        for username in pending {
                            println!(" > {username}");
                        }
                        println!("-----------------------");
                    }
                }
                "approve" => {
                    if argument.is_empty() {
                        println!("Usage: approve <username>");
                        continue;
                    }
                    let username = match normalize_username(argument) {
                        Some(username) => username,
                        None => {
                            println!("Invalid username");
                            continue;
                        }
                    };
                    let mut users = state.users.write().unwrap();
                    if let Some(was_approved) = users.get(&username).map(|user| user.approved) {
                        users.get_mut(&username).unwrap().approved = true;
                        match save_users(&state.users_file, &users) {
                            Ok(_) => println!("--- Account '{username}' APPROVED ---"),
                            Err(error) => {
                                users.get_mut(&username).unwrap().approved = was_approved;
                                println!("Error approving account: {error}");
                            }
                        }
                    } else {
                        println!("!!! Account '{username}' not found !!!");
                    }
                }
                "setdir" => {
                    if argument.is_empty() {
                        println!("Usage: setdir <absolute_path>");
                        continue;
                    }
                    let new_path = PathBuf::from(argument.trim().trim_matches('"'));
                    if !new_path.is_absolute() {
                        println!("Error: Please provide an ABSOLUTE path.");
                        continue;
                    }
                    if let Err(error) = fs::create_dir_all(&new_path) {
                        println!("Error creating directory: {error}");
                        continue;
                    }
                    *state.upload_folder.write().unwrap() = new_path.clone();
                    let mut settings = load_settings(&state.settings_file);
                    if !settings.is_object() {
                        settings = json!({});
                    }
                    settings["upload_folder"] = json!(new_path.to_string_lossy());
                    match save_settings(&state.settings_file, &settings) {
                        Ok(_) => println!(
                            "--- STORAGE DIRECTORY CHANGED TO: {} ---",
                            new_path.display()
                        ),
                        Err(error) => println!("Error saving settings: {error}"),
                    }
                }
                _ => println!("Unknown command"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_validates_usernames() {
        assert_eq!(normalize_username(" Alice_1 "), Some("alice_1".to_owned()));
        assert_eq!(normalize_username("ab"), None);
        assert_eq!(normalize_username("../admin"), None);
    }

    #[test]
    fn secures_upload_names() {
        assert_eq!(secure_filename("My Photo 1.jpg"), "My_Photo_1.jpg");
        assert_eq!(secure_filename("../secret.txt"), "secret.txt");
    }

    #[test]
    fn formats_original_name() {
        assert_eq!(original_name("photo_1.jpg"), "photo.jpg");
        assert_eq!(original_name("backup"), "backup");
    }

    #[test]
    fn creates_unique_filename() {
        let folder = env::temp_dir().join(format!("storageconnect-test-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("photo.jpg"), b"").unwrap();
        assert_eq!(
            unique_filename(&folder, "photo.jpg").unwrap(),
            "photo_1.jpg"
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn password_hashes_are_salted_and_verifiable() {
        let first = hash_password("correct horse battery staple").unwrap();
        let second = hash_password("correct horse battery staple").unwrap();
        assert_ne!(first, second);
        assert!(verify_password("correct horse battery staple", &first));
        assert!(!verify_password("wrong password", &first));
    }
}
