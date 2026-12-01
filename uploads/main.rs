use axum::extract::path;
use axum::{Router, routing::get};
use std::net::SocketAddr;
pub use tokio::net::TcpListener;
use tower_http::services::{ServeDir};
use tower_http::services::{ServeFile};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::env;
use std::path::Path;
use serde_json::Value;
use std::fs::File;

async fn hello_world() -> &'static str {
    "Hello world!"
}



#[tokio::main]
async fn main() {
let BASE_DIR     = 	std::env::current_dir();
const BASE_UPLOAD_FOLDER: &str = "uploads";
static FRIEND_KEY:&str = "";
let MAX_FILE_SIZE_ = 2000;
const APPROVED_DEVICES_FILE:&str = "approved_devices.json";
const SETTINGS_FILE: &str = "settings.json";

     let router = Router::new()
        .route_service("/", ServeDir::new("static")
          .not_found_service(ServeFile::new("templates/index.html")
        )
    );




    let addr = SocketAddr::from(([127,0,0,1], 8000));
    let tcp = TcpListener::bind(&addr).await.unwrap();

    axum::serve(tcp, router).await.unwrap();

        fn load_setting() -> Result<HashMap<String, serde_json::Value>, Box<dyn std::error::Error>> {
            let file_path = Path::new(SETTINGS_FILE);
            let file_content = std::fs::read_to_string(file_path)?;
            let parsed_data: HashMap<String, serde_json::Value> = serde_json::from_str(&file_content)?;
            Ok(parsed_data)
        }

        fn save_settings(settings: &Value) -> Result<(), Box<dyn std::error::Error>> {
            let file_path = Path::new(SETTINGS_FILE);
            let mut file = File::create(file_path)?;
            serde_json::to_writer_pretty(&mut file, settings)?;

            let settings = load_setting();
            if (settings == )
            Ok(())

        }


  
    }