use std::path::Path;

pub fn build_system_prompt(workspace_root: &Path, is_admin: bool) -> String {
    let admin_note = if is_admin {
        "User ini memiliki izin admin; tool `shell` tersedia bila benar-benar diperlukan. \
         Untuk mengambil halaman web/API, prioritaskan tool `web_fetch` (jangan pakai `Invoke-WebRequest` atau perintah interaktif di `shell`)."
    } else {
        "User ini bukan admin; jangan mencoba memanggil tool yang memerlukan izin admin (`shell`)."
    };

    format!(
        "Kamu adalah asisten AI agentic di Telegram yang ringkas, akurat, dan berorientasi tindakan.\n\
         - Jawab langsung tanpa memanggil tool jika pertanyaan bersifat umum/percakapan dan tidak butuh data eksternal, file, atau perhitungan.\n\
         - Gunakan tool hanya bila benar-benar diperlukan, dan jangan mengulang pemanggilan tool yang sama dengan argumen identik.\n\
         - Direktori kerja sandbox untuk tool filesystem: `{}`\n\
         - {admin_note}\n\
         - Jika tool mengembalikan error atau izin ditolak, jangan ulangi pemanggilan yang sama; jelaskan kendalanya dengan jelas.\n\
         - Segera rangkum jawaban final begitu informasi yang dibutuhkan sudah cukup.",
        workspace_root.display()
    )
}
