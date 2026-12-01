use axum::extract::{DefaultBodyLimit, Multipart};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Router, routing::get_service, routing::post};
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tower_http::services::ServeFile;

const BASE_UPLOAD_FOLDER: &str = "uploads";
const MAX_UPLOAD_SIZE: usize = 2_000 * 1024 * 1024;

#[tokio::main]
async fn main() {
    let router = Router::new()
        .route("/", get_service(ServeFile::new("templates/index.html")))
        .route("/upload", post(upload))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_SIZE));

    let addr = SocketAddr::from(([127, 0, 0, 1], 8000));
    let tcp = TcpListener::bind(&addr)
        .await
        .expect("failed to bind listener");
    axum::serve(tcp, router).await.expect("server failed");
}

async fn upload(mut multipart: Multipart) -> Result<impl IntoResponse, (StatusCode, String)> {
    tokio::fs::create_dir_all(BASE_UPLOAD_FOLDER)
        .await
        .map_err(internal_error)?;

    let mut uploaded_any = false;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?
    {
        if field.name() != Some("file") {
            continue;
        }

        let filename = field
            .file_name()
            .and_then(|name| Path::new(name).file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    "The uploaded file must have a valid filename".to_owned(),
                )
            })?;
        let destination = Path::new(BASE_UPLOAD_FOLDER).join(filename);
        let mut output = match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .await
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err((
                    StatusCode::CONFLICT,
                    format!("A file named {filename} already exists"),
                ));
            }
            Err(error) => return Err(internal_error(error)),
        };

        loop {
            let chunk = match field.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(error) => {
                    drop(output);
                    remove_partial_file(&destination).await?;
                    return Err((StatusCode::BAD_REQUEST, error.to_string()));
                }
            };

            if let Err(error) = output.write_all(&chunk).await {
                drop(output);
                remove_partial_file(&destination).await?;
                return Err(internal_error(error));
            }
        }

        if let Err(error) = output.flush().await {
            drop(output);
            remove_partial_file(&destination).await?;
            return Err(internal_error(error));
        }
        uploaded_any = true;
    }

    if !uploaded_any {
        return Err((
            StatusCode::BAD_REQUEST,
            "No file field was included in the upload".to_owned(),
        ));
    }

    Ok((StatusCode::CREATED, "File uploaded"))
}

async fn remove_partial_file(path: &Path) -> Result<(), (StatusCode, String)> {
    tokio::fs::remove_file(path).await.map_err(internal_error)
}

fn internal_error(error: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}
