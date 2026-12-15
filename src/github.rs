//! GitHub for the open cell database: sign in with the device flow, keep the token in the
//! Keychain, and send a change as one commit plus a pull request.
//!
//! The token only ever goes into the Authorization header. It is never logged, never put in
//! a URL or an argument, and never part of an error text.

use base64::Engine;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Client ID of the OAuth app (not a secret). `REPLACE_ME`: signing in is not set up in this build.
pub const CLIENT_ID: &str = "Ov23liohCkwOK9xHjerq";
/// The database repository; `MC3000_CELLS_REPO` (`owner/name`) replaces it for testing.
pub const REPO: &str = "JacquesToT/mc3000-cells";
const API: &str = "https://api.github.com";
const MAIN: &str = "main";
const KEY_SERVICE: &str = "MC3000 Monitor";
const KEY_USER: &str = "github-token";
const UA: &str = "MC3000-Monitor";

/// The token from this session's sign-in, for when the Keychain cannot keep it.
static SESSION: Mutex<Option<String>> = Mutex::new(None);

/// `(owner, name)` of a repository.
pub type Repo = (String, String);

/// An error for the person to read. `auth`: the sign-in is no longer valid.
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub text: String,
    pub auth: bool,
}

impl From<String> for Fail {
    fn from(text: String) -> Self {
        Fail { text, auth: false }
    }
}

impl From<&str> for Fail {
    fn from(text: &str) -> Self {
        Fail { text: text.to_string(), auth: false }
    }
}

/// What a commit does with one file.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// A file already on GitHub, by its blob SHA (kept, or moved to a new name).
    Blob(String),
    /// New contents, uploaded as a blob.
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// Path in the repository.
    pub path: String,
    /// `None` removes the file.
    pub content: Option<Content>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pr {
    pub number: u64,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

fn repo_part(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn split_repo(s: &str) -> Option<Repo> {
    let (o, n) = s.trim().split_once('/')?;
    (repo_part(o) && repo_part(n)).then(|| (o.to_string(), n.to_string()))
}

fn repo_from(v: Option<String>) -> Repo {
    v.as_deref().and_then(split_repo).unwrap_or_else(|| split_repo(REPO).unwrap())
}

/// The database repository.
pub fn repo() -> Repo {
    repo_from(std::env::var("MC3000_CELLS_REPO").ok())
}

/// Whether this build can sign in (it has a client ID).
pub fn sign_in_available() -> bool {
    !CLIENT_ID.is_empty() && CLIENT_ID != "REPLACE_ME"
}

fn env_token() -> Option<String> {
    std::env::var("MC3000_GITHUB_TOKEN").ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// The token comes from `MC3000_GITHUB_TOKEN` (testing), so signing out does not apply.
pub fn token_from_env() -> bool {
    env_token().is_some()
}

/// `MC3000_GITHUB_TOKEN` first, then this session's sign-in, then the Keychain.
fn token() -> Option<String> {
    env_token().or_else(|| SESSION.lock().ok().and_then(|s| s.clone())).or_else(|| {
        let t = keyring::Entry::new(KEY_SERVICE, KEY_USER).ok()?.get_password().ok()?;
        Some(t.trim().to_string()).filter(|t| !t.is_empty())
    })
}

pub fn has_token() -> bool {
    token().is_some()
}

fn store_token(t: &str) {
    if let Ok(mut s) = SESSION.lock() {
        *s = Some(t.to_string());
    }
    if let Ok(e) = keyring::Entry::new(KEY_SERVICE, KEY_USER) {
        let _ = e.set_password(t);
    }
}

/// Forget the sign-in (Keychain and session).
pub fn sign_out() {
    if let Ok(mut s) = SESSION.lock() {
        *s = None;
    }
    if let Ok(e) = keyring::Entry::new(KEY_SERVICE, KEY_USER) {
        let _ = e.delete_credential();
    }
}

/// Text from GitHub made safe to show: no control characters, not too long.
fn clean(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(300).collect();
    t.trim().to_string()
}

/// A readable error for an HTTP status from GitHub (`msg`: GitHub's own message, if any).
fn status_fail(code: u16, msg: &str) -> Fail {
    let msg = clean(msg);
    let with = |t: &str| if msg.is_empty() { t.to_string() } else { format!("{t} ({msg})") };
    match code {
        401 => Fail {
            text: "GitHub did not accept your sign-in; it may have expired or been withdrawn. Sign in again.".into(),
            auth: true,
        },
        403 | 429 if msg.to_lowercase().contains("rate limit") => "GitHub's limit for your account was reached. Try again later.".into(),
        403 => with("GitHub refused this").into(),
        404 => with("Not found on GitHub").into(),
        _ => with(&format!("GitHub answered with error {code}")).into(),
    }
}

/// A ureq error as text: status and GitHub's message, or the kind of network problem.
/// Headers and URLs are left out.
fn api_error(e: ureq::Error) -> Fail {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&body).ok().and_then(|v| v["message"].as_str().map(str::to_string)).unwrap_or_default();
            status_fail(code, &msg)
        }
        ureq::Error::Transport(t) => format!("No connection to GitHub ({})", t.kind()).into(),
    }
}

fn unreadable() -> Fail {
    "GitHub sent an answer that could not be read".into()
}

/// A SHA from GitHub (40 or 64 hex digits); it goes into URLs, so nothing else is accepted.
fn sha(v: &Value) -> Result<String, Fail> {
    match v.as_str() {
        Some(s) if (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(s.to_string()),
        _ => Err(unreadable()),
    }
}

fn form_post(url: &str, form: &[(&str, &str)]) -> Result<Value, Fail> {
    let r = ureq::post(url)
        .set("Accept", "application/json")
        .set("User-Agent", UA)
        .timeout(Duration::from_secs(30))
        .send_form(form);
    match r {
        Ok(r) => r.into_json().map_err(|_| unreadable()),
        Err(e) => Err(api_error(e)),
    }
}

/// A sign-in waiting for the person to enter `user_code` at `uri`.
pub struct Device {
    pub user_code: String,
    pub uri: String,
    device_code: String,
    interval: u64,
    expires: Instant,
}

/// Start the device flow (scope `public_repo`).
pub fn device_start() -> Result<Device, Fail> {
    if !sign_in_available() {
        return Err("Signing in to GitHub is not set up in this build of MC3000 Monitor.".into());
    }
    let v = form_post("https://github.com/login/device/code", &[("client_id", CLIENT_ID), ("scope", "public_repo")])?;
    if let Some(e) = v["error"].as_str() {
        return Err(format!("GitHub refused the sign-in ({})", clean(e)).into());
    }
    let (Some(device_code), Some(user_code)) = (v["device_code"].as_str(), v["user_code"].as_str()) else {
        return Err(unreadable());
    };
    // The address is opened in the browser: only GitHub's own.
    let uri = v["verification_uri"]
        .as_str()
        .filter(|u| u.starts_with("https://github.com/") && !u.chars().any(|c| c.is_whitespace() || c.is_control()))
        .unwrap_or("https://github.com/login/device")
        .to_string();
    Ok(Device {
        user_code: clean(user_code),
        uri,
        device_code: device_code.to_string(),
        interval: v["interval"].as_u64().unwrap_or(5).clamp(1, 60),
        expires: Instant::now() + Duration::from_secs(v["expires_in"].as_u64().unwrap_or(900).min(1800)),
    })
}

/// Wait until the person approves on GitHub (or the code expires, or `cancel` is set). The
/// token is stored and the account's login returned.
pub fn device_wait(d: &Device, cancel: &AtomicBool) -> Result<String, Fail> {
    let mut interval = d.interval;
    loop {
        let until = Instant::now() + Duration::from_secs(interval);
        while Instant::now() < until {
            if cancel.load(Ordering::Relaxed) {
                return Err("Sign-in cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if Instant::now() > d.expires {
            return Err("The code has expired. Sign in again.".into());
        }
        let v = form_post(
            "https://github.com/login/oauth/access_token",
            &[("client_id", CLIENT_ID), ("device_code", &d.device_code), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code")],
        )?;
        if let Some(t) = v["access_token"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
            store_token(t);
            return Ok(Gh::connect()?.login);
        }
        match v["error"].as_str().unwrap_or("") {
            "authorization_pending" => {}
            "slow_down" => interval = v["interval"].as_u64().unwrap_or(interval + 5).clamp(interval + 1, 120),
            "expired_token" => return Err("The code has expired. Sign in again.".into()),
            "access_denied" => return Err("The sign-in was cancelled on GitHub.".into()),
            e => return Err(format!("Signing in to GitHub failed ({})", clean(e)).into()),
        }
    }
}

/// Lines of the check's comments that start with `REJECTED:`, without that word.
pub fn rejected_lines(comments: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in comments.iter().flat_map(|c| c.lines()) {
        if let Some(r) = l.trim().strip_prefix("REJECTED:") {
            let r = clean(r);
            if !r.is_empty() && !out.contains(&r) && out.len() < 40 {
                out.push(r);
            }
        }
    }
    out
}

/// A signed-in connection. It holds the token, so it is deliberately not `Debug` or `Clone`.
pub struct Gh {
    token: String,
    /// The account's login, in lower case.
    pub login: String,
}

impl Gh {
    /// Take the stored token and ask GitHub whose it is.
    pub fn connect() -> Result<Gh, Fail> {
        let Some(token) = token() else {
            return Err(Fail { text: "Not signed in to GitHub".into(), auth: true });
        };
        let mut gh = Gh { token, login: String::new() };
        let v = gh.call("GET", "/user", None)?;
        let login = v["login"].as_str().unwrap_or("").to_ascii_lowercase();
        // The login becomes part of file names (`<login>--<name>.json`).
        if login.len() > 39 || !crate::celldb::safe_slug(&login) {
            return Err("This GitHub account name cannot be used for the community database".into());
        }
        gh.login = login;
        Ok(gh)
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Fail> {
        let req = ureq::request(method, &format!("{API}{path}"))
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28")
            .set("User-Agent", UA)
            .timeout(Duration::from_secs(30));
        let r = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        match r {
            Ok(r) if r.status() == 204 => Ok(Value::Null),
            Ok(r) => r.into_json().map_err(|_| unreadable()),
            Err(e) => Err(api_error(e)),
        }
    }

    /// The newest commit on `main` and its tree.
    pub fn head(&self, (o, n): &Repo) -> Result<(String, String), Fail> {
        let v = self.call("GET", &format!("/repos/{o}/{n}/git/ref/heads/{MAIN}"), None)?;
        let commit = sha(&v["object"]["sha"])?;
        let v = self.call("GET", &format!("/repos/{o}/{n}/git/commits/{commit}"), None)?;
        Ok((commit, sha(&v["tree"]["sha"])?))
    }

    /// The files under folder `dir` (such as `cells/<slug>`) of a tree: (path inside the
    /// folder, blob SHA). Empty when the folder does not exist.
    pub fn files_in(&self, (o, n): &Repo, tree: &str, dir: &str) -> Result<Vec<(String, String)>, Fail> {
        let mut at = tree.to_string();
        for part in dir.split('/') {
            let v = self.call("GET", &format!("/repos/{o}/{n}/git/trees/{at}"), None)?;
            let entry = v["tree"].as_array().and_then(|a| a.iter().find(|e| e["path"] == part && e["type"] == "tree")).cloned();
            match entry {
                Some(e) => at = sha(&e["sha"])?,
                None => return Ok(Vec::new()),
            }
        }
        let v = self.call("GET", &format!("/repos/{o}/{n}/git/trees/{at}?recursive=1"), None)?;
        if v["truncated"].as_bool() == Some(true) {
            return Err("The cell's folder on GitHub is too large to read".into());
        }
        let mut out = Vec::new();
        for e in v["tree"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            if e["type"] == "blob" {
                let path = e["path"].as_str().ok_or_else(unreadable)?;
                out.push((path.to_string(), sha(&e["sha"])?));
            }
        }
        Ok(out)
    }

    /// Where the branch goes: the database itself for its owner, otherwise the person's
    /// fork, made or brought up to date first.
    pub fn push_repo(&self, upstream: &Repo, step: &dyn Fn(&str)) -> Result<Repo, Fail> {
        let (o, n) = upstream;
        if self.login.eq_ignore_ascii_case(o) {
            return Ok(upstream.clone());
        }
        step("Preparing your copy (fork) of the community database…");
        let v = self.call("POST", &format!("/repos/{o}/{n}/forks"), Some(&json!({ "default_branch_only": true })))?;
        let fork = v["full_name"].as_str().and_then(split_repo).ok_or_else(unreadable)?;
        let (fo, fname) = &fork;
        // A new fork takes a moment before it can be used.
        let start = Instant::now();
        loop {
            match self.call("GET", &format!("/repos/{fo}/{fname}/git/ref/heads/{MAIN}"), None) {
                Ok(_) => break,
                Err(f) if f.auth => return Err(f),
                Err(f) if start.elapsed() > Duration::from_secs(120) => {
                    return Err(format!("Your fork is not ready yet: {}. Try again in a minute.", f.text).into());
                }
                Err(_) => {}
            }
            step("Waiting for GitHub to finish your fork…");
            std::thread::sleep(Duration::from_secs(3));
        }
        // Bring the fork's main up to date. Not fatal: the branch is based on the database's
        // own main either way.
        let _ = self.call("POST", &format!("/repos/{fo}/{fname}/merge-upstream"), Some(&json!({ "branch": MAIN })));
        Ok(fork)
    }

    /// Upload the changes as one commit on top of `base` (whose tree is `base_tree`).
    /// `None` when the result is the same as `base`.
    pub fn commit(&self, (o, n): &Repo, base: &str, base_tree: &str, changes: &[Change], message: &str, step: &dyn Fn(&str)) -> Result<Option<String>, Fail> {
        let uploads = changes.iter().filter(|c| matches!(c.content, Some(Content::Bytes(_)))).count();
        let mut done = 0;
        let mut entries = Vec::new();
        for c in changes {
            let sha_v = match &c.content {
                None => Value::Null,
                Some(Content::Blob(s)) => Value::from(s.as_str()),
                Some(Content::Bytes(b)) => {
                    done += 1;
                    step(&format!("Uploading files ({done} of {uploads})…"));
                    let body = json!({ "content": base64::engine::general_purpose::STANDARD.encode(b), "encoding": "base64" });
                    let v = self.call("POST", &format!("/repos/{o}/{n}/git/blobs"), Some(&body))?;
                    Value::from(sha(&v["sha"])?)
                }
            };
            entries.push(json!({ "path": c.path, "mode": "100644", "type": "blob", "sha": sha_v }));
        }
        let v = self.call("POST", &format!("/repos/{o}/{n}/git/trees"), Some(&json!({ "base_tree": base_tree, "tree": entries })))?;
        let tree = sha(&v["sha"])?;
        if tree == base_tree {
            return Ok(None);
        }
        let v = self.call("POST", &format!("/repos/{o}/{n}/git/commits"), Some(&json!({ "message": message, "tree": tree, "parents": [base] })))?;
        Ok(Some(sha(&v["sha"])?))
    }

    pub fn branch(&self, (o, n): &Repo, name: &str, commit: &str) -> Result<(), Fail> {
        let body = json!({ "ref": format!("refs/heads/{name}"), "sha": commit });
        self.call("POST", &format!("/repos/{o}/{n}/git/refs"), Some(&body)).map(|_| ())
    }

    /// Open a pull request on `main` of the database; `head` is `branch` or `owner:branch`.
    pub fn open_pr(&self, (o, n): &Repo, head: &str, title: &str, body: &str) -> Result<Pr, Fail> {
        let v = self.call("POST", &format!("/repos/{o}/{n}/pulls"), Some(&json!({ "title": title, "head": head, "base": MAIN, "body": body })))?;
        let number = v["number"].as_u64().ok_or_else(unreadable)?;
        let url = v["html_url"]
            .as_str()
            .filter(|u| u.starts_with("https://github.com/") && !u.chars().any(|c| c.is_whitespace() || c.is_control()))
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://github.com/{o}/{n}/pull/{number}"));
        Ok(Pr { number, url })
    }

    pub fn pr_state(&self, (o, n): &Repo, number: u64) -> Result<PrState, Fail> {
        let v = self.call("GET", &format!("/repos/{o}/{n}/pulls/{number}"), None)?;
        Ok(if v["merged"].as_bool() == Some(true) {
            PrState::Merged
        } else if v["state"] == "closed" {
            PrState::Closed
        } else {
            PrState::Open
        })
    }

    /// The comments the database's check (a bot) left on a pull request.
    pub fn bot_comments(&self, (o, n): &Repo, number: u64) -> Result<Vec<String>, Fail> {
        let v = self.call("GET", &format!("/repos/{o}/{n}/issues/{number}/comments?per_page=100"), None)?;
        Ok(v.as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter(|c| c["user"]["type"] == "Bot")
            .filter_map(|c| c["body"].as_str().map(str::to_string))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_override() {
        assert_eq!(repo_from(None), ("JacquesToT".to_string(), "mc3000-cells".to_string()));
        assert_eq!(repo_from(Some(" me/test-cells ".into())), ("me".to_string(), "test-cells".to_string()));
        for bad in ["", "nope", "a/b/c", "../x", "a/..", "a b/c", "a/b?x=1"] {
            assert_eq!(repo_from(Some(bad.into())).0, "JacquesToT", "{bad}");
        }
    }

    #[test]
    fn rejected_lines_are_read() {
        let comments = vec![
            "The check found problems:\n\nREJECTED: cells/x/photos/1.jpg: is 700000 bytes\nREJECTED: cells/x: only the submitter can change it\r\n".to_string(),
            "  REJECTED: cells/x/photos/1.jpg: is 700000 bytes".to_string(), // repeated: shown once
            "REJECTED:   \nNot a reason: REJECTED: inside a line\nSKIP: other".to_string(),
        ];
        assert_eq!(
            rejected_lines(&comments),
            vec!["cells/x/photos/1.jpg: is 700000 bytes".to_string(), "cells/x: only the submitter can change it".to_string()]
        );
        assert!(rejected_lines(&[]).is_empty());
        // Control characters from the comment are dropped.
        assert_eq!(rejected_lines(&["REJECTED: a\u{1b}[31mb".to_string()]), vec!["a[31mb".to_string()]);
    }

    #[test]
    fn status_errors() {
        let f = status_fail(401, "Bad credentials");
        assert!(f.auth);
        assert!(!status_fail(404, "Not Found").auth);
        assert!(status_fail(403, "API rate limit exceeded for user").text.contains("limit"));
        assert_eq!(status_fail(422, "Validation Failed").text, "GitHub answered with error 422 (Validation Failed)");
        assert_eq!(status_fail(500, "").text, "GitHub answered with error 500");
    }

    #[test]
    fn shas_are_checked() {
        assert!(sha(&Value::from("a".repeat(40))).is_ok());
        assert!(sha(&Value::from("../../x")).is_err());
        assert!(sha(&Value::from("g".repeat(40))).is_err());
        assert!(sha(&Value::Null).is_err());
    }

    #[test]
    fn sign_in_needs_a_client_id() {
        if CLIENT_ID == "REPLACE_ME" {
            assert!(!sign_in_available());
            // Refused before any network call. (`Device` holds a code, so it is not `Debug`.)
            assert!(matches!(device_start(), Err(f) if f.text.contains("not set up")));
        }
    }
}
