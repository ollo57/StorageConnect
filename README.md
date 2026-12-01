# StorageConnect

The Axum server serves the web page and accepts file uploads at `POST /upload`.
The page sends multipart requests with a `file` field; files are saved in the
server's `uploads` folder. Existing filenames are not overwritten, and uploads
are limited to 2,000 MiB per request.

Uploads are currently unauthenticated and share one folder. Add authentication
and per-device routing before exposing the server to untrusted users.