//! Read-only tests against a real server. Ignored by default; set the FERRY_TEST_* variables:
//! FERRY_TEST_HOST, FERRY_TEST_PORT (22), FERRY_TEST_USER, FERRY_TEST_PASSWORD, FERRY_TEST_ROOT.

use ferry_core::{AuthMethod, HostKeys, Protocol, RemoteError, Root, Secrets, Session, Site};

fn site() -> Option<(Site, Secrets)> {
    let host = std::env::var("FERRY_TEST_HOST").ok()?;
    let root = std::env::var("FERRY_TEST_ROOT").ok()?;
    let site = Site {
        id: "live-test".into(),
        name: host.clone(),
        protocol: Protocol::Sftp,
        port: std::env::var("FERRY_TEST_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(22),
        host,
        user: std::env::var("FERRY_TEST_USER").ok()?,
        auth: AuthMethod::Password,
        roots: vec![Root {
            label: "Test".into(),
            path: root,
        }],
        download_dir: None,
    };
    let secrets = Secrets::memory_only();
    secrets.remember_password("live-test", &std::env::var("FERRY_TEST_PASSWORD").ok()?);
    Some((site, secrets))
}

async fn open(site: &Site, secrets: &Secrets, hk: &HostKeys) -> Session {
    match Session::open(site.clone(), secrets, hk).await {
        Ok(s) => s,
        Err(RemoteError::HostKeyUnknown { host, port, pin, .. }) => {
            hk.trust_pin(&host, port, &pin).unwrap();
            Session::open(site.clone(), secrets, hk).await.unwrap()
        }
        Err(e) => panic!("{e}"),
    }
}

#[tokio::test]
#[ignore]
async fn sftp_lists_root_and_refuses_outside() {
    let Some((site, secrets)) = site() else {
        eprintln!("FERRY_TEST_* not set; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let hk = HostKeys::at(dir.path().join("known_hosts"));
    let mut s = open(&site, &secrets, &hk).await;
    let root = site.roots[0].path.clone();
    let entries = s.list(&root).await.unwrap();
    eprintln!("{} entries in {root}", entries.len());
    assert!(s.list("/etc").await.is_err());
    eprintln!("usage: {:?}", s.usage(&root).await.unwrap());
    s.close().await;
}
