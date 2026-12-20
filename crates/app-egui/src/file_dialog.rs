use std::path::{Path, PathBuf};
use std::process::Command;

fn unescape_posix_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn percent_decode_utf8(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn strip_leading_slash_for_windows_drive(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes.len() == 3 || bytes[3] == b'/' || bytes[3] == b'\\')
    {
        &path[1..]
    } else {
        path
    }
}

/// PowerShell preamble forcing UTF-8 console I/O so CJK and Unicode paths on Windows 10/11
/// are written verbatim instead of being corrupted into replacement characters (U+FFFD).
pub const WINDOWS_PS_UTF8_PREAMBLE: &str = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; [Console]::InputEncoding = [System.Text.Encoding]::UTF8;";

/// Wraps a Windows PowerShell dialog snippet with [`WINDOWS_PS_UTF8_PREAMBLE`].
pub fn wrap_windows_ps_utf8(script: &str) -> String {
    format!("{WINDOWS_PS_UTF8_PREAMBLE}\n{}", script.trim())
}

/// Normalizes a user-pasted file path from Finder, Terminal, PowerShell, or `file://` URLs.
///
/// Preserves existing verbatim paths, strips matching outer quotes, decodes `file://` URLs,
/// unescapes POSIX shell backslashes (e.g. `\ `), and expands leading `~/`.
pub fn parse_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    if Path::new(trimmed).exists() {
        return PathBuf::from(trimmed);
    }

    let (unquoted, was_single_quoted) =
        if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
            (&trimmed[1..trimmed.len() - 1], true)
        } else if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
            (&trimmed[1..trimmed.len() - 1], false)
        } else {
            (trimmed, false)
        };

    let normalized = if let Some(rest) = unquoted.strip_prefix("file://") {
        let stripped = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode_utf8(stripped);
        strip_leading_slash_for_windows_drive(&decoded).to_string()
    } else if !was_single_quoted
        && (cfg!(unix) || unquoted.starts_with('/') || unquoted.starts_with("~/"))
    {
        unescape_posix_path(unquoted)
    } else {
        unquoted.to_string()
    };

    if let Some(rest) = normalized.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest);
    }

    PathBuf::from(normalized)
}

fn run_dialog_command_with_env(
    program: &str,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    for &(k, v) in envs {
        cmd.env(k, v);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn run_dialog_command(program: &str, args: &[&str]) -> Option<String> {
    run_dialog_command_with_env(program, args, &[])
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sanitize_ascii_alnum_ext(ext: &str, fallback: &str) -> String {
    let cleaned: String = ext
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn ensure_extension(mut path: PathBuf, ext: &str) -> PathBuf {
    let clean_ext = ext.trim_start_matches('.');
    if !clean_ext.is_empty() && path.extension().is_none() {
        path.set_extension(clean_ext);
    }
    path
}

fn default_file_name_with_ext(default_name: &str, ext: &str) -> String {
    let clean_ext = ext.trim_start_matches('.');
    let trimmed = default_name.trim();
    let base = if trimmed.is_empty() {
        "untitled"
    } else {
        trimmed
    };
    if clean_ext.is_empty() {
        return base.to_string();
    }
    let suffix = format!(".{clean_ext}");
    if base.to_ascii_lowercase().ends_with(&suffix.to_ascii_lowercase()) {
        base.to_string()
    } else {
        format!("{base}{suffix}")
    }
}

/// Opens a native multi-file picker for importing video, audio, or image media.
pub fn pick_media_files() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
set picked to choose file with prompt "Import Media" with multiple selections allowed
set out to ""
repeat with f in picked
    set out to out & POSIX path of f & linefeed
end repeat
return out
"#;
        run_dialog_command("osascript", &["-e", script])
            .map(|stdout| {
                stdout
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(target_os = "windows")]
    {
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.OpenFileDialog
$d.Title = 'Import Media'
$d.Multiselect = $true
$d.Filter = 'Media Files|*.mp4;*.mov;*.mkv;*.webm;*.m4v;*.avi;*.mp3;*.wav;*.m4a;*.aac;*.flac;*.ogg;*.png;*.jpg;*.jpeg;*.svg;*.svgz|All Files|*.*'
if ($d.ShowDialog() -eq 'OK') { $d.FileNames -join "`n" }
"#,
        );
        run_dialog_command("powershell", &["-NoProfile", "-STA", "-Command", &ps])
            .map(|stdout| {
                stdout
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--multiple",
                "--separator=\n",
                "--title=Import Media",
            ],
        ) {
            return stdout
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .collect();
        }
        if let Some(stdout) = run_dialog_command(
            "kdialog",
            &["--getopenfilename", ".", "--multiple", "--separate-output"],
        ) {
            return stdout
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .collect();
        }
        Vec::new()
    }
}

/// Resolves the best starting directory for the Open Project dialog:
/// 1. Parent directory of the currently open project (if any and existing),
/// 2. `~/Movies/CollieCut` (macOS) / `%USERPROFILE%\Videos\CollieCut` (Windows) / `~/Videos/CollieCut` (Linux),
/// 3. `~/Movies` / `~/Videos` (if existing).
pub fn default_projects_dir(current_project_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(parent) = current_project_path.and_then(Path::parent)
        && parent.is_dir()
    {
        return Some(parent.to_path_buf());
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        #[cfg(target_os = "macos")]
        let video_root = PathBuf::from(&home).join("Movies");
        #[cfg(not(target_os = "macos"))]
        let video_root = {
            let v = PathBuf::from(&home).join("Videos");
            if v.is_dir() {
                v
            } else {
                PathBuf::from(&home).join("Movies")
            }
        };
        let colliecut_dir = video_root.join("CollieCut");
        if colliecut_dir.is_dir() {
            return Some(colliecut_dir);
        }
        if video_root.is_dir() {
            return Some(video_root);
        }
    }
    None
}

/// Resolves a guaranteed-writable absolute directory for default video/FCPXML/EDL exports.
/// Prevents macOS `.app` bundles (whose Finder `cwd` is read-only `/`) and Windows `Program Files`
/// launches from ever attempting to write relative export paths into read-only directories.
pub fn default_export_dir(current_project_path: Option<&Path>) -> PathBuf {
    if let Some(dir) = default_projects_dir(current_project_path)
        && std::fs::metadata(&dir).is_ok_and(|m| !m.permissions().readonly())
    {
        return dir;
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let home_pb = PathBuf::from(&home);
        let desktop = home_pb.join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
        if home_pb.is_dir() {
            return home_pb;
        }
    }
    std::env::temp_dir()
}

/// Sanitizes a project title for safe use as a cross-platform filename stem.
pub fn sanitize_filename_stem(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "export".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Resolves `raw_path` into an absolute export file path with the expected extension.
/// Relative or empty paths are anchored inside [`default_export_dir`] rather than `cwd` (`/` on macOS `.app`).
pub fn resolve_export_output_path(
    raw_path: &Path,
    current_project_path: Option<&Path>,
    project_name: &str,
    ext: &str,
) -> PathBuf {
    let clean_ext = ext.trim_start_matches('.');
    let mut path = raw_path.to_path_buf();
    if path.as_os_str().is_empty() {
        let stem = sanitize_filename_stem(project_name);
        path = PathBuf::from(default_file_name_with_ext(&stem, clean_ext));
    }
    if path.is_relative() {
        path = default_export_dir(current_project_path).join(path);
    }
    ensure_extension(path, clean_ext)
}

/// Opens a native file picker to open an existing `.ccut.json` project or `storyboard.json`.
pub fn pick_open_project() -> Option<PathBuf> {
    let initial = default_projects_dir(None);
    pick_open_project_in(initial.as_deref())
}

/// Preserve the optional-path API for callers that do not display errors.
#[cfg(target_os = "macos")]
pub fn pick_open_project_in(initial_dir: Option<&Path>) -> Option<PathBuf> {
    try_pick_open_project_in(initial_dir).ok().flatten()
}

#[cfg(not(target_os = "macos"))]
pub fn try_pick_open_project_in(initial_dir: Option<&Path>) -> Result<Option<PathBuf>, String> {
    Ok(pick_open_project_in(initial_dir))
}

#[cfg(target_os = "macos")]
pub fn try_pick_open_project_in(initial_dir: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let dir = initial_dir.filter(|p| p.is_dir());
    open_with_default_fallback(dir, |dir| {
        let script = r#"
try
    set folderPath to system attribute "COLLIECUT_DEFAULT_DIR"
    if folderPath is "" then
        return POSIX path of (choose file with prompt "Open CollieCut Project" of type {"public.json", "json"})
    end if
    set defLoc to (POSIX file folderPath) as alias
    return POSIX path of (choose file with prompt "Open CollieCut Project" of type {"public.json", "json"} default location defLoc)
on error number -128
    return "cancelled"
end try
"#;
        let output = Command::new("/usr/bin/osascript")
            .args(["-e", script])
            .env("COLLIECUT_DEFAULT_DIR", dir.unwrap_or(Path::new("")))
            .output()
            .map_err(|err| err.to_string())?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr);
            return Err(format!("{} ({})", detail.trim(), output.status));
        }
        let stdout = String::from_utf8(output.stdout).map_err(|err| err.to_string())?;
        match stdout.trim_end_matches(['\r', '\n']) {
            "cancelled" => Ok(None),
            path if Path::new(path).is_absolute() => Ok(Some(PathBuf::from(path))),
            _ => Err("osascript returned no valid project path".to_string()),
        }
    })
}

#[cfg(any(target_os = "macos", test))]
fn open_with_default_fallback(
    dir: Option<&Path>,
    mut pick: impl FnMut(Option<&Path>) -> Result<Option<PathBuf>, String>,
) -> Result<Option<PathBuf>, String> {
    match pick(dir) {
        Err(err) if dir.is_some() => {
            tracing::warn!(%err, "Retrying project picker without a default directory");
            pick(None)
        }
        result => result,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn pick_open_project_in(initial_dir: Option<&Path>) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let init_dir = initial_dir
            .filter(|p| p.is_dir())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.OpenFileDialog
$d.Title = 'Open CollieCut Project'
$d.Filter = 'CollieCut Project (*.ccut.json;*.json)|*.ccut.json;*.json|All Files|*.*'
if ($env:COLLIECUT_DEFAULT_DIR) { $d.InitialDirectory = $env:COLLIECUT_DEFAULT_DIR }
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command_with_env(
            "powershell",
            &["-NoProfile", "-STA", "-Command", &ps],
            &[("COLLIECUT_DEFAULT_DIR", init_dir.as_str())],
        )
        .map(PathBuf::from)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let filename_arg = initial_dir
            .filter(|p| p.is_dir())
            .map(|p| format!("--filename={}/", p.to_string_lossy()));
        let mut zenity_args = vec![
            "--file-selection".to_string(),
            "--title=Open CollieCut Project".to_string(),
            "--file-filter=CollieCut Project | *.ccut.json *.json".to_string(),
        ];
        if let Some(ref f) = filename_arg {
            zenity_args.push(f.clone());
        }
        let zenity_refs: Vec<&str> = zenity_args.iter().map(String::as_str).collect();
        if let Some(stdout) = run_dialog_command("zenity", &zenity_refs) {
            return Some(PathBuf::from(stdout));
        }
        let kdir = initial_dir
            .filter(|p| p.is_dir())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        run_dialog_command("kdialog", &["--getopenfilename", &kdir, "*.ccut.json *.json"])
            .map(PathBuf::from)
    }
}

/// Opens a native save-file dialog for saving a `.ccut.json` project.
pub fn pick_save_project(default_name: &str) -> Option<PathBuf> {
    let suggested = default_file_name_with_ext(default_name, "ccut.json");

    #[cfg(target_os = "macos")]
    {
        let script = r#"
on run argv
    set p to choose file name with prompt "Save CollieCut Project" default name (item 1 of argv)
    return POSIX path of p
end run
"#;
        run_dialog_command("osascript", &["-e", script, "--", &suggested])
            .map(|p| ensure_extension(PathBuf::from(p), "ccut.json"))
    }

    #[cfg(target_os = "windows")]
    {
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.SaveFileDialog
$d.Title = 'Save CollieCut Project'
$d.FileName = $env:COLLIECUT_DIALOG_NAME
$d.Filter = 'CollieCut Project (*.ccut.json)|*.ccut.json|JSON (*.json)|*.json'
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command_with_env(
            "powershell",
            &["-NoProfile", "-STA", "-Command", &ps],
            &[("COLLIECUT_DIALOG_NAME", &suggested)],
        )
        .map(|p| ensure_extension(PathBuf::from(p), "ccut.json"))
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--save",
                "--title=Save CollieCut Project",
                "--filename",
                &suggested,
            ],
        ) {
            return Some(ensure_extension(PathBuf::from(stdout), "ccut.json"));
        }
        run_dialog_command(
            "kdialog",
            &["--getsavefilename", &suggested, "*.ccut.json *.json"],
        )
        .map(|p| ensure_extension(PathBuf::from(p), "ccut.json"))
    }
}

/// Opens a native file picker for importing an external `.srt` subtitle file.
pub fn pick_srt_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
set p to choose file with prompt "Import SRT Subtitles" of type {"srt", "txt", "public.plain-text"}
return POSIX path of p
"#;
        run_dialog_command("osascript", &["-e", script]).map(PathBuf::from)
    }

    #[cfg(target_os = "windows")]
    {
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.OpenFileDialog
$d.Title = 'Import SRT Subtitles'
$d.Filter = 'SubRip Subtitles (*.srt)|*.srt|All Files|*.*'
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command("powershell", &["-NoProfile", "-STA", "-Command", &ps]).map(PathBuf::from)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--title=Import SRT Subtitles",
                "--file-filter=SubRip Subtitles | *.srt",
            ],
        ) {
            return Some(PathBuf::from(stdout));
        }
        run_dialog_command("kdialog", &["--getopenfilename", ".", "*.srt"]).map(PathBuf::from)
    }
}

/// Opens a native open-file dialog for selecting a local `.ttf` / `.otf` / `.ttc` / `.otc` font file.
pub fn pick_font_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
set p to choose file with prompt "Select Font File (.ttf / .otf / .ttc)" of type {"ttf", "otf", "ttc", "otc", "public.font"}
return POSIX path of p
"#;
        run_dialog_command("osascript", &["-e", script]).map(PathBuf::from)
    }

    #[cfg(target_os = "windows")]
    {
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.OpenFileDialog
$d.Title = 'Select Font File'
$d.Filter = 'Font Files (*.ttf;*.otf;*.ttc;*.otc)|*.ttf;*.otf;*.ttc;*.otc|All Files|*.*'
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command("powershell", &["-NoProfile", "-STA", "-Command", &ps]).map(PathBuf::from)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--title=Select Font File",
                "--file-filter=Font Files | *.ttf *.otf *.ttc *.otc",
            ],
        ) {
            return Some(PathBuf::from(stdout));
        }
        run_dialog_command(
            "kdialog",
            &["--getopenfilename", ".", "*.ttf *.otf *.ttc *.otc"],
        )
        .map(PathBuf::from)
    }
}

/// Opens a native save-file dialog for exporting timeline subtitles as `.srt`.
pub fn pick_save_srt(default_name: &str) -> Option<PathBuf> {
    let suggested = default_file_name_with_ext(default_name, "srt");

    #[cfg(target_os = "macos")]
    {
        let script = r#"
set defName to system attribute "COLLIECUT_DEFAULT_NAME"
return POSIX path of (choose file name with prompt "Export SRT Subtitles" default name defName)
"#;
        run_dialog_command_with_env(
            "osascript",
            &["-e", script],
            &[("COLLIECUT_DEFAULT_NAME", suggested.as_str())],
        )
        .map(|p| ensure_extension(PathBuf::from(p), "srt"))
    }

    #[cfg(target_os = "windows")]
    {
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.SaveFileDialog
$d.Title = 'Export SRT Subtitles'
$d.FileName = $env:COLLIECUT_DEFAULT_NAME
$d.Filter = 'SubRip Subtitles (*.srt)|*.srt|All Files|*.*'
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command_with_env(
            "powershell",
            &["-NoProfile", "-STA", "-Command", &ps],
            &[("COLLIECUT_DEFAULT_NAME", suggested.as_str())],
        )
        .map(|p| ensure_extension(PathBuf::from(p), "srt"))
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--save",
                "--confirm-overwrite",
                "--title=Export SRT Subtitles",
                &format!("--filename={suggested}"),
                "--file-filter=SubRip Subtitles | *.srt",
            ],
        ) {
            return Some(ensure_extension(PathBuf::from(stdout), "srt"));
        }
        run_dialog_command(
            "kdialog",
            &["--getsavefilename", &suggested, "*.srt"],
        )
        .map(|p| ensure_extension(PathBuf::from(p), "srt"))
    }
}

/// Opens a native file picker for importing a CollieCut plugin manifest (`.json`).
pub fn pick_plugin_json_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
set p to choose file with prompt "Import CollieCut Plugin (.json)" of type {"json", "public.json", "public.plain-text"}
return POSIX path of p
"#;
        run_dialog_command("osascript", &["-e", script]).map(PathBuf::from)
    }

    #[cfg(target_os = "windows")]
    {
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.OpenFileDialog
$d.Title = 'Import CollieCut Plugin (.json)'
$d.Filter = 'CollieCut Plugin Manifest (*.json)|*.json|All Files|*.*'
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command("powershell", &["-NoProfile", "-STA", "-Command", &ps]).map(PathBuf::from)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--title=Import CollieCut Plugin (.json)",
                "--file-filter=CollieCut Plugin | *.json",
            ],
        ) {
            return Some(PathBuf::from(stdout));
        }
        run_dialog_command("kdialog", &["--getopenfilename", ".", "*.json"]).map(PathBuf::from)
    }
}

/// Opens a native file picker for selecting a 3-10s reference voice clip (`.wav`/`.mp3`/`.m4a`)
/// for zero-shot voice cloning TTS plugins.
pub fn pick_audio_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
set p to choose file with prompt "Select Reference Voice Audio (.wav / .mp3 / .m4a)" of type {"wav", "mp3", "m4a", "aiff", "flac", "public.audio"}
return POSIX path of p
"#;
        run_dialog_command("osascript", &["-e", script]).map(PathBuf::from)
    }

    #[cfg(target_os = "windows")]
    {
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.OpenFileDialog
$d.Title = 'Select Reference Voice Audio'
$d.Filter = 'Audio Files|*.wav;*.mp3;*.m4a;*.flac;*.ogg|All Files|*.*'
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command("powershell", &["-NoProfile", "-STA", "-Command", &ps]).map(PathBuf::from)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--title=Select Reference Voice Audio",
                "--file-filter=Audio | *.wav *.mp3 *.m4a *.flac",
            ],
        ) {
            return Some(PathBuf::from(stdout));
        }
        run_dialog_command("kdialog", &["--getopenfilename", ".", "*.wav *.mp3 *.m4a"])
            .map(PathBuf::from)
    }
}

/// Reveals a directory in the host OS file manager (Finder / Explorer / xdg-open).
pub fn open_folder_in_os(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(dir).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer").arg(dir).spawn();
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = Command::new("xdg-open").arg(dir).spawn();
    }
}

/// Opens an `http://` or `https://` URL in the user's default system browser.
pub fn open_url_in_browser(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(trimmed).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", trimmed]).spawn();
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = Command::new("xdg-open").arg(trimmed).spawn();
    }
}

/// Opens a native folder picker starting in `initial_dir` (when provided and existing).
pub fn pick_folder_in(initial_dir: Option<&Path>, title: &str) -> Option<PathBuf> {
    let dialog_title = if title.trim().is_empty() {
        "Select Folder"
    } else {
        title.trim()
    };

    #[cfg(target_os = "macos")]
    {
        if let Some(dir) = initial_dir.filter(|p| p.is_dir()) {
            let dir_str = dir.to_string_lossy().into_owned();
            let script = r#"
set promptText to system attribute "COLLIECUT_DIALOG_TITLE"
set defLoc to POSIX file (system attribute "COLLIECUT_DEFAULT_DIR")
return POSIX path of (choose folder with prompt promptText default location defLoc)
"#;
            run_dialog_command_with_env(
                "osascript",
                &["-e", script],
                &[
                    ("COLLIECUT_DIALOG_TITLE", dialog_title),
                    ("COLLIECUT_DEFAULT_DIR", dir_str.as_str()),
                ],
            )
            .map(PathBuf::from)
        } else {
            let script = r#"
set promptText to system attribute "COLLIECUT_DIALOG_TITLE"
return POSIX path of (choose folder with prompt promptText)
"#;
            run_dialog_command_with_env(
                "osascript",
                &["-e", script],
                &[("COLLIECUT_DIALOG_TITLE", dialog_title)],
            )
            .map(PathBuf::from)
        }
    }

    #[cfg(target_os = "windows")]
    {
        let init_dir = initial_dir
            .filter(|p| p.is_dir())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.FolderBrowserDialog
$d.Description = $env:COLLIECUT_DIALOG_TITLE
if ($env:COLLIECUT_DEFAULT_DIR) { $d.SelectedPath = $env:COLLIECUT_DEFAULT_DIR }
$d.ShowNewFolderButton = $true
if ($d.ShowDialog() -eq 'OK') { $d.SelectedPath }
"#,
        );
        run_dialog_command_with_env(
            "powershell",
            &["-NoProfile", "-STA", "-Command", &ps],
            &[
                ("COLLIECUT_DIALOG_TITLE", dialog_title),
                ("COLLIECUT_DEFAULT_DIR", init_dir.as_str()),
            ],
        )
        .map(PathBuf::from)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let mut zenity_args = vec![
            "--file-selection".to_string(),
            "--directory".to_string(),
            format!("--title={dialog_title}"),
        ];
        if let Some(dir) = initial_dir.filter(|p| p.is_dir()) {
            zenity_args.push(format!("--filename={}/", dir.to_string_lossy()));
        }
        let zenity_refs: Vec<&str> = zenity_args.iter().map(String::as_str).collect();
        if let Some(stdout) = run_dialog_command("zenity", &zenity_refs) {
            return Some(PathBuf::from(stdout));
        }
        let kdir = initial_dir
            .filter(|p| p.is_dir())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        run_dialog_command(
            "kdialog",
            &["--getexistingdirectory", &kdir, "--title", dialog_title],
        )
        .map(PathBuf::from)
    }
}

/// Opens a native save-file dialog for choosing an export destination with extension `ext`.
pub fn pick_export_path(default_name: &str, ext: &str) -> Option<PathBuf> {
    pick_export_path_in(default_name, ext, None)
}

/// Opens a native save-file dialog starting in `initial_dir` (when provided and existing).
pub fn pick_export_path_in(
    default_name: &str,
    ext: &str,
    initial_dir: Option<&Path>,
) -> Option<PathBuf> {
    let clean_ext = ext.trim_start_matches('.');
    let suggested = default_file_name_with_ext(default_name, clean_ext);

    #[cfg(target_os = "macos")]
    {
        if let Some(dir) = initial_dir.filter(|p| p.is_dir()) {
            let dir_str = dir.to_string_lossy().into_owned();
            let script = r#"
on run argv
    set defLoc to POSIX file (system attribute "COLLIECUT_DEFAULT_DIR")
    set p to choose file name with prompt "Export" default name (item 1 of argv) default location defLoc
    return POSIX path of p
end run
"#;
            run_dialog_command_with_env(
                "osascript",
                &["-e", script, "--", &suggested],
                &[("COLLIECUT_DEFAULT_DIR", dir_str.as_str())],
            )
            .map(|p| ensure_extension(PathBuf::from(p), clean_ext))
        } else {
            let script = r#"
on run argv
    set p to choose file name with prompt "Export" default name (item 1 of argv)
    return POSIX path of p
end run
"#;
            run_dialog_command("osascript", &["-e", script, "--", &suggested])
                .map(|p| ensure_extension(PathBuf::from(p), clean_ext))
        }
    }

    #[cfg(target_os = "windows")]
    {
        let safe_ext = sanitize_ascii_alnum_ext(clean_ext, "mp4");
        let init_dir = initial_dir
            .filter(|p| p.is_dir())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ps = wrap_windows_ps_utf8(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.SaveFileDialog
$d.Title = 'Export'
if ($env:COLLIECUT_DEFAULT_DIR) { $d.InitialDirectory = $env:COLLIECUT_DEFAULT_DIR }
$d.FileName = $env:COLLIECUT_DIALOG_NAME
$ext = $env:COLLIECUT_DIALOG_EXT
$d.Filter = "Output (*.$ext)|*.$ext|All Files|*.*"
if ($d.ShowDialog() -eq 'OK') { $d.FileName }
"#,
        );
        run_dialog_command_with_env(
            "powershell",
            &["-NoProfile", "-STA", "-Command", &ps],
            &[
                ("COLLIECUT_DEFAULT_DIR", &init_dir),
                ("COLLIECUT_DIALOG_NAME", &suggested),
                ("COLLIECUT_DIALOG_EXT", &safe_ext),
            ],
        )
        .map(|p| ensure_extension(PathBuf::from(p), clean_ext))
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let filter = format!("*.{clean_ext}");
        let start_arg = initial_dir
            .filter(|p| p.is_dir())
            .map(|d| d.join(&suggested).to_string_lossy().into_owned())
            .unwrap_or_else(|| suggested.clone());
        if let Some(stdout) = run_dialog_command(
            "zenity",
            &[
                "--file-selection",
                "--save",
                "--title=Export",
                "--filename",
                &start_arg,
            ],
        ) {
            return Some(ensure_extension(PathBuf::from(stdout), clean_ext));
        }
        run_dialog_command("kdialog", &["--getsavefilename", &start_arg, &filter])
            .map(|p| ensure_extension(PathBuf::from(p), clean_ext))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_picker_retries_errors_once_but_never_cancellation() {
        let dir = Some(Path::new("projects"));
        let mut calls = Vec::new();
        let result = open_with_default_fallback(dir, |initial| {
            calls.push(initial.is_some());
            if initial.is_some() {
                Err("default unavailable".into())
            } else {
                Ok(Some(PathBuf::from("测试.ccut.json")))
            }
        });
        assert_eq!(calls, [true, false]);
        assert_eq!(result, Ok(Some(PathBuf::from("测试.ccut.json"))));
        assert_eq!(
            open_with_default_fallback(dir, |initial| {
                assert_eq!(initial, dir);
                Ok(None)
            }),
            Ok(None)
        );
        let mut attempts = 0;
        let failure = open_with_default_fallback(dir, |_| {
            attempts += 1;
            Err("dialog failed".into())
        });
        assert_eq!(attempts, 2);
        assert_eq!(failure, Err("dialog failed".into()));
    }

    #[test]
    fn parse_user_path_handles_quotes_escapes_file_urls_and_home() {
        assert_eq!(parse_user_path(""), PathBuf::new());
        assert_eq!(parse_user_path("   "), PathBuf::new());
        assert_eq!(
            parse_user_path("'/tmp/my clip.mp4'"),
            PathBuf::from("/tmp/my clip.mp4")
        );
        assert_eq!(
            parse_user_path("\"/tmp/my clip.mp4\""),
            PathBuf::from("/tmp/my clip.mp4")
        );
        assert_eq!(
            parse_user_path(r"/tmp/my\ clip\ \(1\).mp4"),
            PathBuf::from("/tmp/my clip (1).mp4")
        );
        assert_eq!(
            parse_user_path("file:///tmp/my%20clip%20%E4%B8%AD%E6%96%87.mp4"),
            PathBuf::from("/tmp/my clip 中文.mp4")
        );
        assert_eq!(
            parse_user_path("file://localhost/tmp/video%20test.mov"),
            PathBuf::from("/tmp/video test.mov")
        );

        if let Ok(home) = std::env::var("HOME") {
            assert_eq!(
                parse_user_path("~/Movies/test.mp4"),
                PathBuf::from(home).join("Movies/test.mp4")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn parse_user_path_preserves_verbatim_existing_path_with_backslash() {
        let dir = std::env::temp_dir().join(format!("colliecut_fd_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(r"clip\verbatim.txt");
        std::fs::write(&file, b"ok").unwrap();

        assert_eq!(parse_user_path(file.to_str().unwrap()), file);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_user_path_strips_leading_slash_from_windows_drive_file_uri() {
        assert_eq!(
            parse_user_path("file:///C:/Users/weiwu/clip.mp4"),
            PathBuf::from("C:/Users/weiwu/clip.mp4")
        );
        assert_eq!(
            parse_user_path("file://localhost/D:/Videos/%E4%B8%AD%E6%96%87%20clip.mp4"),
            PathBuf::from("D:/Videos/中文 clip.mp4")
        );
        assert_eq!(
            parse_user_path("file:///c%3A/Work/project.ccut.json"),
            PathBuf::from("c:/Work/project.ccut.json")
        );
        // Unix paths must remain untouched.
        assert_eq!(
            parse_user_path("file:///Users/weiwu/clip.mp4"),
            PathBuf::from("/Users/weiwu/clip.mp4")
        );
        assert_eq!(
            parse_user_path("file:///a:b/clip.mp4"),
            PathBuf::from("/a:b/clip.mp4")
        );
    }

    #[test]
    fn wrap_windows_ps_utf8_prepends_utf8_console_encoding() {
        let wrapped = wrap_windows_ps_utf8("\nWrite-Output '测试'\n");
        assert!(wrapped.starts_with(WINDOWS_PS_UTF8_PREAMBLE));
        assert!(wrapped.contains("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(wrapped.contains("[Console]::InputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(wrapped.ends_with("Write-Output '测试'"));
    }

    #[test]
    fn sanitize_ascii_alnum_ext_strips_special_chars_and_falls_back() {
        assert_eq!(sanitize_ascii_alnum_ext(".mp4", "mp4"), "mp4");
        assert_eq!(sanitize_ascii_alnum_ext("m4a'; rm", "mp4"), "m4arm");
        assert_eq!(sanitize_ascii_alnum_ext("’'..", "colliecut"), "colliecut");
        assert_eq!(sanitize_ascii_alnum_ext("", "mp4"), "mp4");
    }

    #[test]
    fn resolve_export_output_path_anchors_relative_and_empty_paths_to_writable_abs_dir() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_export_path_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let proj_file = tmp_dir.join("demo.ccut.json");

        // Relative filename anchors into the project's parent directory (never read-only `/`).
        let rel = resolve_export_output_path(
            Path::new("export.mp4"),
            Some(&proj_file),
            "My/Video:Cut",
            "mp4",
        );
        assert!(rel.is_absolute(), "expected absolute path, got {rel:?}");
        assert_eq!(rel, tmp_dir.join("export.mp4"));

        // Empty path uses sanitized project name + extension inside the project dir.
        let empty = resolve_export_output_path(
            Path::new(""),
            Some(&proj_file),
            "My/Video:Cut",
            "mp4",
        );
        assert_eq!(empty, tmp_dir.join("My_Video_Cut.mp4"));

        // Explicit absolute path is preserved untouched (only adding extension if missing).
        let explicit = tmp_dir.join("custom_out");
        let abs = resolve_export_output_path(&explicit, Some(&proj_file), "Ignored", "wav");
        assert_eq!(abs, tmp_dir.join("custom_out.wav"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
