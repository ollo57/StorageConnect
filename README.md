# StorageConnect

StorageConnect is an Axum server for private per-account file backups. It serves
the web dashboard, accepts multipart uploads at `POST /upload`, lists files at
`GET /files`, and serves downloads at `GET /download/{filename}`. Uploads are
limited to 2,000 MiB per request, and duplicate filenames are automatically
renamed rather than overwritten.

## Accounts and approval

Users sign up with a username and password from the dashboard. Usernames are
case-insensitive and may contain letters, numbers, `.`, `_`, and `-` (3-32
characters). Passwords must be 8-128 bytes. Passwords are stored as salted
Argon2 hashes in `users.json`; the plaintext password is not persisted.

New accounts cannot access files until an administrator approves them in the
server console:

- `pending` lists accounts awaiting approval.
- `approve <username>` enables that account.
- `setdir <absolute_path>` changes the persistent upload root.
- `q` exits the admin input loop.

Successful login creates an in-memory session. The browser does not persist the
session token or account credentials, so users log in again after closing or
refreshing the page. Restarting the server invalidates active sessions.

Each account's files are stored in a folder named after its normalized username
under the configured upload root.

Old device approvals and device-named upload folders are not automatically
mapped to accounts; they remain untouched.

The server does not configure HTTPS itself. Put it behind a TLS-enabled reverse
proxy before making it available over an untrusted network so passwords and
session tokens are encrypted in transit.
