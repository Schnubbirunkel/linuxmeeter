//! Looks for updates in the background, so nobody has to open the settings to
//! learn about one: shortly after start and then every few hours, on the
//! channel chosen in the settings. What it finds is shown as a banner in the
//! window (`update_offer` event, `get_update_offer`) and, while the window is
//! hidden, as one desktop notification per version.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::updater::{self, Channel, UpdateInfo};

/// Leaves startup (and the network of a fresh login) alone.
const FIRST: Duration = Duration::from_secs(15);
const EVERY: Duration = Duration::from_secs(3 * 60 * 60);
/// After a failed check (offline, GitHub down).
const RETRY: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
struct Found {
    info: Option<UpdateInfo>,
    /// Version put off with "later": quiet until a newer one or a restart.
    dismissed: Option<String>,
    /// Version already announced.
    announced: Option<String>,
}

impl Found {
    /// The update to show in the window, if any.
    fn offer(&self) -> Option<UpdateInfo> {
        self.info
            .clone()
            .filter(|i| i.available && self.dismissed.as_ref() != Some(&i.latest))
    }

    /// Take the result of a check. Returns whether it is a version that has
    /// not been announced yet. A result for a channel that is no longer the
    /// chosen one (switched while the check ran) is ignored.
    fn take(&mut self, info: UpdateInfo, chosen: Channel) -> bool {
        if info.channel != chosen {
            return false;
        }
        let latest = info.latest.clone();
        self.info = Some(info);
        let new = self.offer().is_some() && self.announced.as_ref() != Some(&latest);
        if new {
            self.announced = Some(latest);
        }
        new
    }
}

/// `(offer, new)`: what to show now, and whether it was not announced before.
type OnChange = Box<dyn Fn(Option<UpdateInfo>, bool) + Send + Sync>;

pub struct UpdateWatch {
    found: Mutex<Found>,
    on_change: OnChange,
}

impl UpdateWatch {
    pub fn start(
        on_change: impl Fn(Option<UpdateInfo>, bool) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let watch = Arc::new(Self {
            found: Mutex::default(),
            on_change: Box::new(on_change),
        });
        let w = watch.clone();
        std::thread::Builder::new()
            .name("lm-updates".into())
            .spawn(move || {
                std::thread::sleep(FIRST);
                loop {
                    let channel = crate::settings::get().update_channel;
                    let wait = match tauri::async_runtime::block_on(updater::check(channel)) {
                        Ok(info) => {
                            w.publish(info);
                            EVERY
                        }
                        Err(e) => {
                            tracing::info!("update check: {e}");
                            RETRY
                        }
                    };
                    std::thread::sleep(wait);
                }
            })
            .expect("spawn update watch");
        watch
    }

    /// Show the result of a check (ours, or one made from the settings).
    pub fn publish(&self, info: UpdateInfo) {
        let (offer, new) = {
            let mut f = self.found.lock().expect("update lock");
            let new = f.take(info, crate::settings::get().update_channel);
            (f.offer(), new)
        };
        (self.on_change)(offer, new);
    }

    pub fn offer(&self) -> Option<UpdateInfo> {
        self.found.lock().expect("update lock").offer()
    }

    pub fn dismiss(&self) {
        let mut f = self.found.lock().expect("update lock");
        f.dismissed = f.info.as_ref().map(|i| i.latest.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::Platform;

    fn info(channel: Channel, latest: &str, available: bool) -> UpdateInfo {
        UpdateInfo {
            channel,
            platform: Platform::Arch,
            current_version: "0.6.0".into(),
            current_sha: String::new(),
            available,
            latest: latest.into(),
            release_url: String::new(),
            asset: None,
        }
    }

    #[test]
    fn a_version_is_announced_once() {
        let mut f = Found::default();
        assert!(!f.take(info(Channel::Stable, "0.6.0", false), Channel::Stable));
        assert!(f.offer().is_none());
        assert!(f.take(info(Channel::Stable, "0.6.1", true), Channel::Stable));
        assert!(!f.take(info(Channel::Stable, "0.6.1", true), Channel::Stable));
        assert_eq!(f.offer().unwrap().latest, "0.6.1");
        assert!(f.take(info(Channel::Stable, "0.6.2", true), Channel::Stable));
    }

    #[test]
    fn a_dismissed_version_stays_quiet_until_a_newer_one() {
        let mut f = Found::default();
        f.take(info(Channel::Stable, "0.6.1", true), Channel::Stable);
        f.dismissed = Some("0.6.1".into());
        assert!(!f.take(info(Channel::Stable, "0.6.1", true), Channel::Stable));
        assert!(f.offer().is_none());
        assert!(f.take(info(Channel::Stable, "0.6.2", true), Channel::Stable));
        assert!(f.offer().is_some());
    }

    #[test]
    fn results_for_the_other_channel_are_ignored() {
        let mut f = Found::default();
        assert!(!f.take(info(Channel::Stable, "0.6.1", true), Channel::Edge));
        assert!(f.offer().is_none());
        // Switching to a channel without an update withdraws the offer.
        f.take(info(Channel::Stable, "0.6.1", true), Channel::Stable);
        f.take(info(Channel::Edge, "0.6.0.r9 (abc)", false), Channel::Edge);
        assert!(f.offer().is_none());
    }
}
