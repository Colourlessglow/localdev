use super::{controls::*, *};
use crate::config::authority;
use crate::favicon::{SiteInfo, discover};
use std::{collections::HashMap, net::SocketAddr};
use tokio::sync::Semaphore;

#[derive(Clone, Copy)]
pub(super) struct Websites {
    owner: Owner,
    https_port: Stored<u16>,
    cache: Signal<HashMap<(String, SocketAddr), SiteInfo>>,
    jobs: Stored<HashMap<(String, SocketAddr), Spawned<()>>>,
    slots: Stored<Arc<Semaphore>>,
}

// Both the HTTPS origin seen by the website and its HTTP backend identify a job.
fn key(route: &Route, https_port: u16) -> (String, SocketAddr) {
    (authority(&route.domain, https_port), route.target())
}

impl Websites {
    pub(super) fn new() -> Self {
        Self {
            owner: Owner::current(),
            https_port: stored(443),
            cache: signal(HashMap::new()),
            jobs: stored(HashMap::new()),
            slots: stored(Arc::new(Semaphore::new(3))),
        }
    }
    pub(super) fn get(self, route: &Route) -> SiteInfo {
        let id = key(route, self.https_port.get());
        self.cache.with(|s| s.get(&id).cloned().unwrap_or_default())
    }
    pub(super) fn sync(self, state: &Snapshot) {
        let https_port = state.cfg.settings.https_port;
        self.https_port.replace(https_port);
        let routes = &state.cfg.routes;
        let active: HashMap<_, _> = routes
            .iter()
            .map(|r| (key(r, https_port), state.running && r.enabled))
            .collect();
        self.jobs.with(|jobs| {
            for (_, task) in jobs.extract_if(|k, _| active.get(k) != Some(&true)) {
                task.cancel()
            }
        });
        self.cache.update(|cache| {
            cache.retain(|k, site| {
                active
                    .get(k)
                    .is_some_and(|running| *running || site.title.is_some() || site.icon.is_some())
            })
        });
        // A LAN permission prompt should be the result of a user action, never a list redraw.
        for route in routes {
            if state.running
                && route.enabled
                && route.ip.is_loopback()
                && !self
                    .cache
                    .with_untracked(|cache| cache.contains_key(&key(route, https_port)))
            {
                self.refresh(route.clone(), |_| {});
            }
        }
    }
    pub(super) fn refresh(self, route: Route, finished: impl FnOnce(&SiteInfo) + 'static) {
        let https_port = self.https_port.get();
        let id = key(&route, https_port);
        if self.jobs.with(|jobs| jobs.contains_key(&id)) {
            return;
        }
        let slots = self.slots.get();
        let job = id.clone();
        let task = self.owner.run(|| {
            spawn(async move {
                let _slot = slots.acquire().await.unwrap();
                let info = discover(&route, https_port).await.unwrap_or_default();
                if self.https_port.get() != https_port {
                    return;
                }
                finished(&info);
                self.jobs.with(|jobs| {
                    jobs.remove(&job);
                });
                self.cache.update(|cache| {
                    cache.insert(job, info);
                });
            })
        });
        self.jobs.with(|jobs| {
            jobs.insert(id, task);
        });
    }
}

#[test]
fn changing_https_port_discards_previous_origin_metadata() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    let websites = Websites::new();
    let mut state = Snapshot::default();
    let route = Route {
        domain: "app.localhost".into(),
        ip: "127.0.0.1".parse().unwrap(),
        port: 5173,
        enabled: true,
    };
    state.cfg.routes.push(route.clone());
    let site = SiteInfo {
        title: Some("App".into()),
        icon: None,
    };
    websites
        .cache
        .set(HashMap::from([(key(&route, 443), site.clone())]));
    websites.sync(&state);
    assert_eq!(websites.get(&route), site);
    state.cfg.settings.https_port = 8443;
    websites.sync(&state);
    assert_eq!(websites.get(&route), SiteInfo::default());
    assert!(websites.cache.with_untracked(HashMap::is_empty));
    websites
        .cache
        .set(HashMap::from([(key(&route, 8443), site.clone())]));
    assert_eq!(websites.get(&route), site);
}

// The same site keeps its mark in the sidebar and toolbar, even with no favicon.
pub(super) fn mark(domain: &str, site: &SiteInfo, side: f32) -> View {
    let tile = row()
        .justify_center()
        .w(px(side))
        .h(px(side))
        .flex_none()
        .rounded(px(side * 0.29))
        .shadow_2xs();
    if let Some(src) = &site.icon {
        return tile.bg(WHITE).child(
            image(src.clone())
                .w(px(side * 0.76))
                .h(px(side * 0.76))
                .object_fit(nsh_core::ResizeMode::Contain),
        );
    }
    let letter = domain
        .chars()
        .next()
        .unwrap_or('L')
        .to_ascii_uppercase()
        .to_string();
    let palette = [
        (0x6288f2, 0x3954b7),
        (0xa180ed, 0x7547be),
        (0x35b6bb, 0x087b8e),
        (0xef9d56, 0xc55c38),
        (0x5f9cd7, 0x3e6298),
        (0xe781a1, 0xb53e70),
    ];
    let hash = domain
        .bytes()
        .fold(0usize, |v, c| v.wrapping_mul(31).wrapping_add(c as usize));
    let (a, b) = palette[hash % palette.len()];
    tile.bg_linear_to_br()
        .gradient_from(rgb(a))
        .gradient_to(rgb(b))
        .child(
            text(letter)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(side * 0.52))
                .text_color(WHITE),
        )
}
