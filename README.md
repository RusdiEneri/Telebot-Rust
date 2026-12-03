# Telebot-Rust

Bot Telegram agentic production-grade berbasis **Rust** (`edition = "2021"`, `rust-version = "1.94"`) yang dibangun di atas **`teloxide` 0.17** dan **NVIDIA NIM API (`Nemotron`)** (`https://integrate.api.nvidia.com/v1`), siap dikompilasi menjadi **single binary** (`musl`/`glibc`/MSVC).

---

## Konteks Sistem & Arsitektur

Bot ini dirancang untuk pemakaian harian dengan kemampuan **multi-step reasoning** (`think -> tool call -> observe -> repeat`), pemanggilan tool paralel, memori percakapan persisten, serta guardrail keamanan di setiap batas layer.

- **Clean Architecture 4 Layer** (single crate modular):
  - **Presentation (`src/bot/`)**: `teloxide` Dispatcher, command (`/start`, `/help`, `/reset`, `/tools`, `/status`), fail-closed untuk pesan tanpa pengirim (`msg.from == None`), redaksi token URL Telegram, serta `TelegramStreamSink` (debounced streaming `edit_message_text`, filter blok `<think>...</think>`, rollover `4096` UTF-16 code units, konversi Markdown ke Telegram HTML pada pesan final dengan fallback plain-text).
  - **Application (`src/agent/`)**: `AgentOrchestrator` (serialisasi konkurensi per `chat_id` via `DashMap<i64, Arc<Mutex<()>>>`, turn timeout 180 detik) dan `run_agent` (normalisasi argumen kosong `"" -> "{}"`, self-correction JSON rusak, deteksi duplicate tool call, dan sintesis jawaban final tanpa tool saat batas langkah tercapai).
  - **Domain (`src/domain/`)**: Model pesan (`ChatMessage`, `Role`, `ToolCall`), error terstruktur (`thiserror`), serta port trait murni (`LlmClient`, `Tool`, `ToolCatalog`, `MemoryStore`, `AccessPolicy`) tanpa dependensi I/O.
  - **Infrastructure (`src/llm/`, `src/tools/`, `src/memory/`, `src/security/`, `src/config.rs`)**:
    - **LLM**: `NemotronClient` di atas `reqwest` (`rustls`), SSE parser (`eventsource-stream`), dan retry eksponensial + `Retry-After` (`backon`).
    - **Memory**: `HybridMemoryStore` (L1 cache RAM `DashMap` + L2 SQLite WAL via `sqlx` dengan embedded migrations di `migrations/`).
    - **Security**: `AllowlistAccessPolicy` (`ALLOWED_USER_IDS` open-by-default jika kosong, `ADMIN_USER_IDS` fail-closed jika kosong), `UserRateLimiter` (`governor` per `UserId`), dan `secrecy::SecretString`.

Detail cetak biru lengkap tersedia di [ARCHITECTURE.md](./ARCHITECTURE.md).

### Tools Bawaan

| Tool | Fungsi | Guardrail Keamanan |
| :--- | :--- | :--- |
| `calculator` | Evaluasi ekspresi aritmetika (`+`, `-`, `*`, `/`, `%`, `^`, kurung) | Pure Rust parser (tanpa shell/`eval`) |
| `filesystem` | `read_file`, `write_file`, `list_dir` di dalam workspace | `canonicalize()` wajib di dalam `TOOL_WORKSPACE_ROOT` (anti path traversal) |
| `web_fetch` | HTTP GET teks/JSON dari URL publik | Blokir IP privat/loopback/link-local/metadata (anti-SSRF), `Policy::none()`, DNS pinning |
| `shell` | Eksekusi perintah shell di `workspace_root` | **Admin-only** (`ADMIN_USER_IDS`), `stdin(Stdio::null())`, timeout 15 detik, `kill_on_drop` |

Semua output tool juga dipotong aman pada batas UTF-8 maksimal `16 KiB` (`max_tool_output_bytes`).

---

## Persiapan Kredensial & Konfigurasi

Sebelum menjalankan bot di platform mana pun, siapkan:

1. **Telegram Bot Token**: Buat bot baru melalui `@BotFather` di Telegram, lalu salin tokennya.
2. **NVIDIA NIM API Key**: Daftar/login di [NVIDIA Build](https://build.nvidia.com/) dan buat API Key (`nvapi-...`).
3. **Telegram User ID Anda** (opsional, untuk admin/allowlist): Cek melalui `@userinfobot` di Telegram.

### Pengaturan `.env`

Salin template `.env.example` menjadi `.env`:

```bash
cp .env.example .env
```

Isi variabel utama di `.env`:

```dotenv
TELEGRAM_BOT_TOKEN=123456789:AAH_token_bot_anda
NVIDIA_API_KEY=nvapi-api_key_nvidia_anda
NEMOTRON_MODEL=nvidia/llama-3.3-nemotron-super-49b-v1
NEMOTRON_BASE_URL=https://integrate.api.nvidia.com/v1
DATABASE_URL=sqlite://data/telebot.db

# Isi Telegram User ID (pisahkan koma untuk lebih dari satu).
# Kosong = tidak ada admin (ShellTool terkunci).
ADMIN_USER_IDS=123456789

# Kosong = semua user Telegram boleh memakai bot. Isi ID untuk membatasi akses.
ALLOWED_USER_IDS=

# 0 = unlimited (tanpa batas langkah / tanpa rate limit).
AGENT_MAX_STEPS=0
RATE_LIMIT_PER_MINUTE=0
RATE_LIMIT_BURST=0

TOOL_WORKSPACE_ROOT=./workspace
CONFIG_PATH=./config/default.toml
RUST_LOG=info,telebot_rust=debug,sqlx=warn
```

> **Catatan**: Nilai default non-secret juga ada di `config/default.toml`. Variabel di `.env` dan environment variables sistem akan menimpa `config/default.toml`.

---

## Panduan Instalasi & Menjalankan Bot

### 1. Windows / RDP (PowerShell)

**Prasyarat**: Git, Rust `1.94+`, dan Visual Studio 2022 Build Tools (`VCTools`, diperlukan linker MSVC untuk compile `libsqlite3-sys` bundled).

```powershell
# 1. Install Git, Rustup, dan VS Build Tools (jalankan sekali jika belum ada)
winget install --id Git.Git -e --accept-package-agreements --accept-source-agreements
winget install --id Rustlang.Rustup -e --accept-package-agreements --accept-source-agreements
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-package-agreements --accept-source-agreements --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"

# 2. Buka PowerShell baru agar cargo masuk PATH, lalu clone repository
git clone https://github.com/RusdiEneri/Telebot-Rust
cd Telebot-Rust

# 3. Siapkan konfigurasi
Copy-Item .env.example .env
notepad .env   # isi TELEGRAM_BOT_TOKEN, NVIDIA_API_KEY, ADMIN_USER_IDS

# 4. Jalankan bot (mode dev atau release)
cargo run
# atau build production binary:
cargo run --release
```

---

### 2. Linux VPS (Ubuntu / Debian)

```bash
# 1. Install dependencies sistem & Rust toolchain
sudo apt update && sudo apt install -y git curl build-essential pkg-config ca-certificates
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"

# 2. Clone repository & siapkan .env
git clone https://github.com/RusdiEneri/Telebot-Rust
cd Telebot-Rust
cp .env.example .env
nano .env        # isi token & API key
chmod 600 .env   # amankan permission file secret

# 3. Compile binary release
cargo build --release

# 4. Jalankan langsung
./target/release/telebot-rust
```

#### Menjalankan di Background dengan `systemd` (Disarankan untuk VPS)

Buat unit file `/etc/systemd/system/telebot-rust.service`:

```ini
[Unit]
Description=Telebot-Rust Agentic Telegram Bot
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=ubuntu
WorkingDirectory=/home/ubuntu/Telebot-Rust
EnvironmentFile=/home/ubuntu/Telebot-Rust/.env
ExecStart=/home/ubuntu/Telebot-Rust/target/release/telebot-rust
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
```

Aktifkan dan jalankan service:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now telebot-rust
sudo journalctl -u telebot-rust -f
```

---

### 3. Docker (VPS / Server Container)

`Dockerfile` menggunakan multi-stage build (`rust:1-alpine` -> `alpine:3.21` non-root dengan `ca-certificates` dan `musl` static binary):

```bash
# 1. Clone & siapkan .env
git clone https://github.com/RusdiEneri/Telebot-Rust
cd Telebot-Rust
cp .env.example .env
nano .env

# 2. Build image & jalankan container
mkdir -p data workspace
docker build -t telebot-rust:latest .
docker run -d \
  --name telebot-rust \
  --restart unless-stopped \
  --env-file .env \
  -v "$(pwd)/data:/app/data" \
  -v "$(pwd)/workspace:/app/workspace" \
  --read-only \
  telebot-rust:latest

# Cek log
docker logs -f telebot-rust
```

---

### 4. Android (Termux)

```bash
# 1. Update Termux & install compiler + Rust + Git
pkg update && pkg upgrade -y
pkg install -y git rust clang pkg-config openssl ca-certificates

# 2. Clone repository & siapkan .env
git clone https://github.com/RusdiEneri/Telebot-Rust
cd Telebot-Rust
cp .env.example .env
nano .env   # isi TELEGRAM_BOT_TOKEN & NVIDIA_API_KEY

# 3. Compile & jalankan (gunakan --release agar hemat RAM & cepat)
cargo run --release
```

> **Tips Termux**: Proses compile pertama memakan waktu beberapa menit dan RAM ~1–2 GB. Jika RAM perangkat terbatas, jalankan `cargo build --release -j 2` untuk membatasi jumlah job paralel compiler.

---

## Commands Bot Telegram

- `/start` — Sapaan awal & ringkasan kemampuan bot
- `/help` — Daftar perintah yang tersedia
- `/reset` — Hapus riwayat percakapan chat saat ini (RAM & SQLite)
- `/tools` — Daftar tool aktif beserta status izin admin Anda
- `/status` — Informasi model Nemotron aktif, batas langkah, rate limit, dan status admin

---

## Testing & Verifikasi Lokal

```bash
# Jalankan unit test & integration test (mock LLM + tool registry)
cargo test

# Static analysis & lint ketat
cargo clippy --all-targets -- -D warnings

# Cek format kode
cargo fmt --all -- --check
```
