// Compiled by measure-popup.py with the original and current refresh methods.
#![allow(dead_code)]
use motion::Motion;
use std::{
    collections::{HashMap, HashSet},
    hint::black_box,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

type Image = Vec<u8>;
const RESIZE_MS: u64 = 200;

#[derive(Default)]
struct View {
    apps: Vec<AppRow>,
    icons: HashMap<PathBuf, Option<Arc<Image>>>,
    dragging: Option<Target>,
}

impl View {
    fn live_apps(&self) -> usize {
        self.apps.iter().filter(|r| !r.leaving).count()
    }

    fn warm(old: &[AppVolume], image: &Arc<Image>) -> Self {
        let mut view = Self::default();
        let paths = old.iter().filter_map(|a| a.icon_path.clone()).collect();
        view.ui_after(old.to_vec(), paths, false, image, Instant::now());
        view.dragging = Some(Target::App(old[0].key.clone()));
        view.apps[0].local_percent = Some(75);
        view
    }
}

fn app(i: usize) -> AppVolume {
    let path = format!(r"C:\Program Files\Vendor{0:04}\Software\App{0:04}.exe", i);
    AppVolume {
        key: path.to_ascii_lowercase(),
        endpoint_id: "{0.0.0.00000000}.{11223344-A4DF-1111-2222-3344668899AA}".into(),
        name: format!("Software {i}"),
        icon_path: Some(path.into()),
        percent: 50,
        muted: false,
        system: false,
    }
}

fn check_equivalence() {
    let image = Arc::new(vec![42]);
    let mut a = View::default();
    let mut b = View::default();
    let mut shared = app(2);
    shared.icon_path = app(0).icon_path;
    let mut system = app(3);
    system.icon_path = None;
    system.system = true;
    let old = vec![app(0), app(1), shared, system];
    let mut now = Instant::now();
    for (i, (apps, animate)) in [
        (old.clone(), false),
        (old.clone(), true),
        (vec![app(1), app(0)], true),
        (vec![app(1), app(0)], true),
        (old.into_iter().rev().collect(), true),
        (vec![app(4), app(5)], false),
        (vec![], true),
        (vec![], false),
    ]
    .into_iter()
    .enumerate()
    {
        now += Duration::from_millis(40);
        if i == 1 {
            for view in [&mut a, &mut b] {
                view.dragging = Some(Target::App(app(0).key));
                view.apps[0].local_percent = Some(75);
                view.icons
                    .insert(app(0).icon_path.unwrap(), Some(Arc::new(vec![17])));
                view.icons.insert(app(1).icon_path.unwrap(), None);
            }
        }
        let x = a.lookup_before(&apps);
        let y = b.lookup_after(&apps);
        assert_eq!(x, y);
        assert_eq!(
            a.ui_before(apps.clone(), x, animate, &image, now),
            b.ui_after(apps, y, animate, &image, now)
        );
        assert_eq!(a.icons, b.icons);
        assert_eq!(a.apps.len(), b.apps.len());
        for (l, r) in a.apps.iter().zip(&b.apps) {
            assert_eq!(l.app, r.app);
            assert_eq!(l.icon, r.icon);
            assert_eq!(l.local_percent, r.local_percent);
            assert_eq!(l.leaving, r.leaving);
            assert_eq!(l.presence.from, r.presence.from);
            assert_eq!(l.presence.to, r.presence.to);
        }
    }
}

fn main() {
    check_equivalence();
    let image = Arc::new(vec![42; 2048]);
    println!("case      apps   UI before   UI after   lookup before   lookup after (median us)");
    for n in [5, 10, 100, 1000] {
        let old: Vec<_> = (0..n).map(app).collect();
        for case in ["same", "remove", "paths", "swap"] {
            let mut apps = old.clone();
            match case {
                "remove" => apps = apps.into_iter().step_by(2).collect(),
                "paths" => {
                    for (i, a) in apps.iter_mut().enumerate() {
                        a.icon_path = app(i + n).icon_path;
                    }
                }
                "swap" => apps = (n..2 * n).map(app).collect(),
                _ => {}
            }
            let mut times = [vec![], vec![], vec![], vec![]];
            let samples = if n <= 10 { 501 } else { 31 };
            for i in 0..samples {
                for version in [i % 2, 1 - i % 2] {
                    let mut view = View::warm(&old, &image);
                    let copy = apps.clone();
                    let start = Instant::now();
                    let missing = if version == 0 {
                        black_box(&view).lookup_before(black_box(&apps))
                    } else {
                        black_box(&view).lookup_after(black_box(&apps))
                    };
                    times[2 + version].push(start.elapsed().as_nanos());
                    assert_eq!(
                        missing.len(),
                        if matches!(case, "swap" | "paths") {
                            n
                        } else {
                            0
                        }
                    );
                    let start = Instant::now();
                    let changes = if version == 0 {
                        view.ui_before(black_box(copy), missing, case != "swap", &image, start)
                    } else {
                        view.ui_after(black_box(copy), missing, case != "swap", &image, start)
                    };
                    times[version].push(start.elapsed().as_nanos());
                    assert_eq!(changes, (case != "same", case == "remove"));
                    assert_eq!(view.icons.len(), apps.len());
                    assert_eq!(view.apps.len(), n);
                    for (i, row) in view.apps.iter().enumerate() {
                        assert_eq!(row.leaving, case == "remove" && i % 2 == 1);
                        assert_eq!(row.presence.to, if row.leaving { 0. } else { 1. });
                        assert_eq!(row.local_percent, (i == 0 && case != "swap").then_some(75));
                        assert_eq!(&row.app, if case == "remove" { &old[i] } else { &apps[i] });
                        assert!(row.icon.is_some());
                        assert_eq!(
                            view.icons.contains_key(row.app.icon_path.as_ref().unwrap()),
                            !row.leaving
                        );
                    }
                }
            }
            let [u0, u1, b0, b1] = times.map(|mut v| {
                v.sort_unstable();
                v[samples / 2] as f64 / 1000.
            });
            println!("{case:8} {n:5} {u0:11.2} {u1:10.2} {b0:15.2} {b1:14.2}");
        }
    }
}
