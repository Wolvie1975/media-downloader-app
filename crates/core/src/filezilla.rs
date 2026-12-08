//! Import sites from FileZilla's Site Manager (`sitemanager.xml`, or a File › Export file).
//!
//! Only what Ferry can use comes across: name, protocol, host, port, user, login type, key file
//! and a saved password. Allowed drives are chosen in Ferry afterwards.

use std::path::{Path, PathBuf};

use base64::Engine;

use crate::config::{AuthMethod, Config, Protocol, Site, slugify};
use crate::secrets::Redacted;

/// A site read from FileZilla, with its saved password if there was a readable one.
#[derive(Debug, Clone)]
pub struct ImportedSite {
    /// `id` is a placeholder: the caller assigns a unique one.
    pub site: Site,
    pub password: Option<Redacted>,
    /// Something the user should know about this site ("imported as FTPS", …).
    pub note: Option<String>,
}

#[derive(Debug, Default)]
pub struct Import {
    pub sites: Vec<ImportedSite>,
    /// (site name, why it was skipped)
    pub skipped: Vec<(String, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("no FileZilla site list found (looked in {0})")]
    NotFound(String),
    #[error("can't read {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("not a FileZilla site file: {0}")]
    Format(String),
}

/// Where FileZilla keeps its site list: native, old-style and Flatpak installs.
pub fn candidate_paths() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(cfg) = directories::BaseDirs::new().map(|b| b.config_dir().to_path_buf()) {
        v.push(cfg.join("filezilla/sitemanager.xml"));
    }
    if let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) {
        v.push(home.join(".filezilla/sitemanager.xml"));
        v.push(home.join(".var/app/org.filezillaproject.Filezilla/config/filezilla/sitemanager.xml"));
    }
    v
}

/// The first site list that exists.
pub fn find() -> Result<PathBuf, ImportError> {
    let paths = candidate_paths();
    paths.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
        ImportError::NotFound(
            paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        )
    })
}

pub fn import_file(path: &Path) -> Result<Import, ImportError> {
    let xml = std::fs::read_to_string(path).map_err(|source| ImportError::Io {
        path: path.into(),
        source,
    })?;
    parse(&xml)
}

/// Parse a FileZilla XML file. Servers inside folders are included ("Folder / Name").
pub fn parse(xml: &str) -> Result<Import, ImportError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| ImportError::Format(e.to_string()))?;
    let root = doc.root_element();
    if root.tag_name().name() != "FileZilla3" {
        return Err(ImportError::Format(format!(
            "root element is <{}>",
            root.tag_name().name()
        )));
    }
    let mut out = Import::default();
    for servers in root.children().filter(|n| n.has_tag_name("Servers")) {
        walk(servers, &mut Vec::new(), &mut out);
    }
    Ok(out)
}

fn walk(node: roxmltree::Node, folders: &mut Vec<String>, out: &mut Import) {
    for child in node.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "Folder" => {
                // The folder's name is its own text, before the nested elements.
                let name = child
                    .children()
                    .filter(|n| n.is_text())
                    .filter_map(|n| n.text())
                    .collect::<String>();
                folders.push(name.trim().to_string());
                walk(child, folders, out);
                folders.pop();
            }
            "Server" => server(child, folders, out),
            _ => {}
        }
    }
}

fn text<'a>(node: roxmltree::Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

fn server(node: roxmltree::Node, folders: &[String], out: &mut Import) {
    // Name: <Name>, or (older files) the server element's own text.
    let own_text = node
        .children()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect::<String>();
    let host = text(node, "Host").unwrap_or_default().to_string();
    let base_name = text(node, "Name").map(str::to_string).or_else(|| {
        let t = own_text.trim();
        (!t.is_empty()).then(|| t.to_string())
    });
    let base_name = base_name.unwrap_or_else(|| host.clone());
    let name = folders
        .iter()
        .filter(|f| !f.is_empty())
        .cloned()
        .chain(std::iter::once(base_name))
        .collect::<Vec<_>>()
        .join(" / ");

    if host.is_empty() {
        out.skipped.push((name, "no host".into()));
        return;
    }

    // FileZilla's protocol numbers.
    let mut note = None;
    let protocol = match text(node, "Protocol").and_then(|p| p.parse::<u32>().ok()).unwrap_or(0) {
        1 => Protocol::Sftp,
        4 => Protocol::Ftps, // FTP over explicit TLS (required)
        0 => {
            // "Use explicit FTP over TLS if available": Ferry has no "if available".
            note = Some("imported as FTPS; if the server has no TLS, switch it to FTP".to_string());
            Protocol::Ftps
        }
        6 => Protocol::Ftp, // plain FTP (insecure)
        3 => {
            out.skipped
                .push((name, "implicit FTPS (port 990) isn't supported".into()));
            return;
        }
        other => {
            out.skipped.push((name, format!("protocol {other} isn't SFTP or FTP")));
            return;
        }
    };

    // A blank port in FileZilla is stored as 0 or left out: use the standard one.
    let port = text(node, "Port")
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(protocol.default_port());

    let mut user = text(node, "User").unwrap_or_default().to_string();
    let mut password = None;
    // FileZilla login types: 0 anonymous, 1 normal, 2 ask, 3 interactive, 4 account, 5 key file.
    let auth = match text(node, "Logontype").and_then(|t| t.parse::<u32>().ok()).unwrap_or(1) {
        0 => {
            user = "anonymous".into();
            password = Some(Redacted::new("anonymous@"));
            AuthMethod::Password
        }
        5 if protocol == Protocol::Sftp => match text(node, "Keyfile") {
            Some(k) => AuthMethod::Key { path: PathBuf::from(k) },
            None => AuthMethod::Agent,
        },
        _ => AuthMethod::Password,
    };
    if user.is_empty() {
        out.skipped.push((name, "no user name".into()));
        return;
    }

    if password.is_none()
        && auth == AuthMethod::Password
        && let Some(p) = node.children().find(|n| n.has_tag_name("Pass"))
    {
        let raw = p.text().unwrap_or_default().trim();
        match p.attribute("encoding") {
            Some("base64") => {
                password = base64::engine::general_purpose::STANDARD
                    .decode(raw)
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .filter(|s| !s.is_empty())
                    .map(Redacted::new);
            }
            Some("crypt") => {
                let n = "password is protected by FileZilla's master password; enter it in Ferry";
                note = Some(match note {
                    Some(prev) => format!("{prev}; {n}"),
                    None => n.to_string(),
                });
            }
            _ if !raw.is_empty() => password = Some(Redacted::new(raw)), // very old files: plain text
            _ => {}
        }
    }

    out.sites.push(ImportedSite {
        site: Site {
            id: String::new(),
            name,
            protocol,
            host,
            port,
            user,
            auth,
            roots: Vec::new(),
            download_dir: text(node, "LocalDir").map(PathBuf::from),
        },
        password,
        note,
    });
}

/// Add imported sites to `config`, giving each a unique id. Sites Ferry already has (same
/// protocol, host, port and user) are moved to `skipped`. Returns the sites that were added.
/// `reserved` ids are never handed out.
pub fn merge(config: &mut Config, import: Import, reserved: &[&str]) -> (Vec<ImportedSite>, Vec<(String, String)>) {
    let mut added = Vec::new();
    let mut skipped = import.skipped;
    for mut s in import.sites {
        let same = |e: &Site| {
            e.protocol == s.site.protocol
                && e.host.eq_ignore_ascii_case(&s.site.host)
                && e.port == s.site.port
                && e.user == s.site.user
        };
        if let Some(e) = config.sites.iter().find(|e| same(e)) {
            skipped.push((s.site.name, format!("already in Ferry as \"{}\"", e.name)));
            continue;
        }
        let base = slugify(&s.site.name);
        let taken = |id: &str| reserved.contains(&id) || config.sites.iter().any(|e| e.id == id);
        let mut id = base.clone();
        let mut n = 2;
        while taken(&id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        s.site.id = id;
        config.sites.push(s.site.clone());
        added.push(s);
    }
    (added, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?>
<FileZilla3 version="3.69.1" platform="*nix">
  <Servers>
    <Server>
      <Host>psb23747.seedbox.io</Host>
      <Port>0</Port>
      <Protocol>1</Protocol>
      <Type>0</Type>
      <User>psb23747</User>
      <Pass encoding="base64">aHVudGVyMg==</Pass>
      <Logontype>1</Logontype>
      <Name>New site</Name>
    </Server>
    <Folder expanded="1">Home
      <Server>
        <Host>nas.lan</Host>
        <Port>2222</Port>
        <Protocol>1</Protocol>
        <User>jc</User>
        <Logontype>5</Logontype>
        <Keyfile>/home/jc/.ssh/id_ed25519</Keyfile>
        <LocalDir>/home/jc/Videos</LocalDir>
        <Name>NAS</Name>
      </Server>
      <Server>
        <Host>ftp.lan</Host>
        <Protocol>0</Protocol>
        <User>u</User>
        <Pass encoding="crypt">xyz</Pass>
        <Logontype>1</Logontype>
        <Name>Old FTP</Name>
      </Server>
    </Folder>
    <Server>
      <Host>implicit.example</Host>
      <Protocol>3</Protocol>
      <User>u</User>
      <Name>Implicit</Name>
    </Server>
    <Server>
      <Host>s3.example</Host>
      <Protocol>7</Protocol>
      <User>u</User>
      <Name>S3</Name>
    </Server>
  </Servers>
</FileZilla3>"#;

    #[test]
    fn imports_filezilla_sites() {
        let r = parse(SAMPLE).unwrap();
        assert_eq!(r.sites.len(), 3);

        let seedbox = &r.sites[0];
        assert_eq!(seedbox.site.name, "New site");
        assert_eq!(seedbox.site.protocol, Protocol::Sftp);
        assert_eq!(seedbox.site.port, 22); // blank port → standard
        assert_eq!(seedbox.site.user, "psb23747");
        assert_eq!(seedbox.site.auth, AuthMethod::Password);
        assert_eq!(seedbox.password.as_ref().unwrap().expose(), "hunter2");

        let nas = &r.sites[1];
        assert_eq!(nas.site.name, "Home / NAS");
        assert_eq!(nas.site.port, 2222);
        assert_eq!(
            nas.site.auth,
            AuthMethod::Key {
                path: "/home/jc/.ssh/id_ed25519".into()
            }
        );
        assert!(nas.password.is_none());
        assert_eq!(nas.site.download_dir.as_deref(), Some(Path::new("/home/jc/Videos")));

        let ftp = &r.sites[2];
        assert_eq!(ftp.site.protocol, Protocol::Ftps);
        assert_eq!(ftp.site.port, 21);
        assert!(ftp.password.is_none());
        let note = ftp.note.as_deref().unwrap();
        assert!(note.contains("FTPS") && note.contains("master password"));

        let skipped: Vec<_> = r.skipped.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(skipped, ["Implicit", "S3"]);
    }

    #[test]
    fn merge_assigns_ids_and_skips_duplicates() {
        let mut config = Config::default();
        let (added, _) = merge(&mut config, parse(SAMPLE).unwrap(), &["unsaved"]);
        assert_eq!(added.len(), 3);
        let ids: Vec<_> = config.sites.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["new-site", "home-nas", "home-old-ftp"]);

        // Importing again adds nothing; a different user on the same host is a new site.
        let mut again = parse(SAMPLE).unwrap();
        again.sites[0].site.user = "other".into();
        let (added, skipped) = merge(&mut config, again, &["unsaved"]);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].site.id, "new-site-2");
        assert!(
            skipped
                .iter()
                .any(|(n, why)| n == "Home / NAS" && why.contains("already"))
        );
    }

    #[test]
    fn rejects_other_files() {
        assert!(parse("<html/>").is_err());
        assert!(parse("not xml").is_err());
    }

    #[test]
    fn password_never_printed() {
        let r = parse(SAMPLE).unwrap();
        assert!(!format!("{:?}", r.sites).contains("hunter2"));
    }
}
