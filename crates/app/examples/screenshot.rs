//! Dev tool: render the main window offscreen with sample data (like the design board) to a PNG.
//! cargo run -p ferry --example screenshot -- out.png [scene]
//! Scenes: main (default), empty, sitemanager, log, hostkey, exists.

use std::rc::Rc;

use slint::Rgb8Pixel;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, ModelRc, VecModel};

slint::include_modules!();

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn m<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

fn tile(name: &str, meta: &str, dir: bool, sel: bool) -> Tile {
    Tile {
        name: name.into(),
        meta: meta.into(),
        is_dir: dir,
        is_video: !dir,
        selected: sel,
        focused: sel,
    }
}

fn arc(used: f32) -> String {
    let a = used * std::f32::consts::TAU;
    let (x, y) = (28.0 + 24.0 * a.sin(), 28.0 - 24.0 * a.cos());
    format!(
        "M 28 4 A 24 24 0 {} 1 {x:.2} {y:.2}",
        if a > std::f32::consts::PI { 1 } else { 0 }
    )
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| "ferry.png".into());
    let scene = args.get(2).cloned().unwrap_or_else(|| "main".into());
    let (w, h) = (1280u32, 800u32);
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let ui = AppWindow::new()?;
    window.set_size(slint::PhysicalSize::new(w, h));

    let shell = ui.global::<Shell>();
    shell.set_title_site("media.lan (SFTP)".into());
    shell.set_connect_text("sftp://jcarpio@media.lan:22".into());

    let r = ui.global::<Remote>();
    r.set_status(match scene.as_str() {
        "empty" => 0,
        "disconnected" => 4,
        _ => 3,
    });
    r.set_message("Ferry copies files from a server to this computer. It never changes the server.".into());
    if scene == "disconnected" {
        r.set_message("You disconnected. Downloads in the queue carry on.".into());
    }
    r.set_site_name("MEDIA.LAN".into());
    r.set_roots(m(vec![
        RootTab {
            label: "Media 1".into(),
            free: "0.9 TB free".into(),
            used: 0.9,
            has_usage: true,
            active: true,
        },
        RootTab {
            label: "Media 2".into(),
            free: "2.1 TB free".into(),
            used: 0.48,
            has_usage: true,
            active: false,
        },
    ]));
    r.set_crumbs(m(vec![
        Crumb {
            label: "Media 1".into(),
        },
        Crumb { label: "Movies".into() },
    ]));
    r.set_folder_info("12 items · 186 GB".into());
    r.set_selection_summary("1 selected · 14.6 GB".into());
    r.set_can_copy(true);
    r.set_strip_state(1);
    r.set_tiles(m(vec![
        tile("Collections", "Folder", true, false),
        tile("Extras", "Folder", true, false),
        tile("Arrival (2016).mkv", "14.6 GB · Dec 6", false, true),
        tile("Blade Runner 2049.mkv", "22.1 GB · Dec 4", false, false),
        tile("Dune Part Two.mkv", "19.8 GB · Nov 30", false, false),
        tile("Heat (1995).mkv", "17.0 GB · Nov 28", false, false),
        tile("Her (2013).mkv", "9.4 GB · Nov 21", false, false),
        tile("Interstellar.mkv", "24.3 GB · Nov 19", false, false),
        tile("Moon (2009).mkv", "7.2 GB · Nov 12", false, false),
        tile("Sicario.mkv", "12.9 GB · Nov 3", false, false),
        tile("Prisoners.mkv", "15.5 GB · Oct 30", false, false),
        tile("Tenet.mkv", "20.6 GB · Oct 22", false, false),
    ]));

    let l = ui.global::<Local>();
    l.set_summary("2 drives · 3.4 TB free".into());
    l.set_drives(m(vec![
        DriveCard {
            label: "Fedora".into(),
            mount: "/".into(),
            device: "nvme0n1p3".into(),
            free: "390 GB".into(),
            total: "1 TB".into(),
            used: 0.61,
            arc: arc(0.61).into(),
            video: 0.08,
            images: 0.05,
            docs: 0.19,
            other: 0.29,
            scanned: true,
            meta: "NVMe SSD · btrfs".into(),
            selected: false,
        },
        DriveCard {
            label: "Storage".into(),
            mount: "/mnt/storage".into(),
            device: "sda1".into(),
            free: "2.9 TB".into(),
            total: "4 TB".into(),
            used: 0.27,
            arc: arc(0.27).into(),
            video: 0.17,
            images: 0.06,
            docs: 0.01,
            other: 0.03,
            scanned: true,
            meta: "SATA HDD · ext4".into(),
            selected: true,
        },
    ]));
    l.set_path("/mnt/storage/Media/Inbox".into());
    let row = |n: &str, s: &str, d: &str, dir: bool, sel: bool| LocalRow {
        name: n.into(),
        size: s.into(),
        modified: d.into(),
        is_dir: dir,
        is_up: n == "..",
        selected: sel,
    };
    l.set_rows(m(vec![
        row("..", "", "", true, false),
        row("Arrival (2016).mkv", "14.6 GB", "Dec 6, 22:41", false, false),
        row("Moon (2009).mkv", "7.2 GB", "Dec 5, 19:02", false, true),
        row("Her (2013).mkv", "9.4 GB", "Dec 3, 20:15", false, false),
        row("Subtitles", "—", "Dec 3, 20:15", true, false),
        row("cover-art", "—", "Nov 29, 11:40", true, false),
    ]));

    let q = ui.global::<Queue>();
    q.set_queued_count(2);
    q.set_done_count(41);
    q.set_failed_count(1);
    q.set_status("2 workers · 48.2 MB/s".into());
    q.set_eta("12.4 GB left · done in about 5 min".into());
    let qr = |id, route: &str, p, sp: &str, eta: &str, st| QueueRow {
        id,
        route: route.into(),
        progress: p,
        speed: sp.into(),
        eta: eta.into(),
        state: st,
        error: "".into(),
        retryable: false,
        fresh: false,
    };
    q.set_queue(m(vec![
        qr(
            1,
            "Media 1/Movies/Arrival (2016).mkv → /mnt/storage/Media/Inbox/",
            0.64,
            "41.0 MB/s",
            "2:10",
            1,
        ),
        qr(
            2,
            "Media 2/Shows/Severance/S02E01.mkv → /mnt/storage/Media/",
            0.0,
            "queued",
            "—",
            0,
        ),
    ]));
    let lg = ui.global::<Log>();
    lg.set_lines(m(vec![
        LogLine {
            time: "14:02:11".into(),
            level: 2,
            target: "ferry_core::sftp".into(),
            message: "SFTP connected host=media.lan".into(),
        },
        LogLine {
            time: "14:03:40".into(),
            level: 1,
            target: "ferry_core::transfer".into(),
            message: "network error, retrying in 3 s id=7".into(),
        },
        LogLine {
            time: "14:03:44".into(),
            level: 0,
            target: "ferry_core::transfer".into(),
            message: "download failed id=7 remote=/mnt/media1/x.mkv error=network: connection reset".into(),
        },
    ]));

    let d = ui.global::<Dialogs>();
    match scene.as_str() {
        "log" => q.set_tab(3),
        "hostkey" => {
            d.set_title("First time connecting to media.lan".into());
            d.set_body("Check that this fingerprint matches the server's before you trust it.".into());
            d.set_detail("SHA256:q3fKxQn8vHk2c1v6YH0pXg7lBzA9yW2eR4tU5iO6pLm".into());
            d.set_open(1);
        }
        "exists" => {
            d.set_title("big.bin already exists".into());
            d.set_body("There's already a file with this name in /mnt/storage/Media/Inbox.".into());
            d.set_open(5);
        }
        "sitemanager" => {
            let s = ui.global::<Sites>();
            s.set_sites(m(vec![SiteItem {
                id: "media-lan".into(),
                name: "media.lan".into(),
                proto: "SFTP · media.lan".into(),
            }]));
            s.set_current(0);
            s.set_name("media.lan".into());
            s.set_host("media.lan".into());
            s.set_user("ferry".into());
            s.set_auth(1);
            s.set_key_path("/home/jcarpio/.ssh/id_ed25519".into());
            s.set_roots(m(vec![
                RootEdit {
                    label: "Media 1".into(),
                    path: "/media1".into(),
                    status: 1,
                    note: "214 items".into(),
                },
                RootEdit {
                    label: "Media 2".into(),
                    path: "/media2".into(),
                    status: 2,
                    note: "not found: /media2".into(),
                },
            ]));
            s.set_test_message("Connected, but 1 drive(s) can't be listed (marked !).".into());
            s.set_visible(true);
        }
        _ => {}
    }

    // Let layouts settle, then render.
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        let mut buf = vec![Rgb8Pixel { r: 0, g: 0, b: 0 }; (w * h) as usize];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buf, w as usize);
        });
        let raw: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        image::save_buffer(&out, &raw, w, h, image::ExtendedColorType::Rgb8)?;
    }
    println!("{out}");
    Ok(())
}
