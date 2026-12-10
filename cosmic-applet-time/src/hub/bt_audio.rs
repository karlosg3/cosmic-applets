use std::{collections::HashMap, time::Duration};

use cosmic::iced::{Subscription, futures::SinkExt, stream};
use serde::Deserialize;
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtHeadsetProfile {
    pub card_name: String,
    pub active_profile: String,
    pub a2dp_profile: String,
    pub hfp_profile: String,
}

impl BtHeadsetProfile {
    pub fn is_a2dp(&self) -> bool {
        self.active_profile.starts_with("a2dp")
    }
}

#[derive(Debug, Deserialize)]
struct PactlCard {
    name: String,
    #[serde(default)]
    properties: HashMap<String, String>,
    #[serde(default)]
    profiles: HashMap<String, PactlProfile>,
    #[serde(default)]
    active_profile: String,
}

#[derive(Debug, Deserialize)]
struct PactlProfile {
    #[serde(default)]
    available: bool,
}

const A2DP_PRIORITY: &[&str] = &[
    "a2dp-sink-ldac",
    "a2dp-sink-aptx_hd",
    "a2dp-sink-aptx",
    "a2dp-sink-aac",
    "a2dp-sink-sbc_xq",
    "a2dp-sink",
];

const HFP_PRIORITY: &[&str] = &[
    "headset-head-unit",
    "headset-head-unit-msbc",
    "headset-head-unit-cvsd",
];

fn pick_best_profile(profiles: &HashMap<String, PactlProfile>, priority: &[&str], prefix: &str) -> Option<String> {
    for &candidate in priority {
        if profiles.get(candidate).is_some_and(|p| p.available) {
            return Some(candidate.to_string());
        }
    }
    profiles
        .iter()
        .find(|(name, info)| info.available && name.starts_with(prefix))
        .map(|(name, _)| name.clone())
}

pub async fn fetch_bt_headset() -> Option<BtHeadsetProfile> {
    let output = Command::new("pactl")
        .args(["-f", "json", "list", "cards"])
        .output()
        .await
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let cards: Vec<PactlCard> = serde_json::from_slice(&output.stdout).ok()?;

    for card in cards {
        if !card.name.starts_with("bluez_card.") {
            continue;
        }
        if let Some(conn) = card.properties.get("api.bluez5.connection") {
            if conn != "connected" {
                continue;
            }
        }

        let Some(a2dp_profile) = pick_best_profile(&card.profiles, A2DP_PRIORITY, "a2dp") else {
            continue;
        };
        let Some(hfp_profile) = pick_best_profile(&card.profiles, HFP_PRIORITY, "headset-head-unit") else {
            continue;
        };

        return Some(BtHeadsetProfile {
            card_name: card.name,
            active_profile: card.active_profile,
            a2dp_profile,
            hfp_profile,
        });
    }

    None
}

pub async fn set_card_profile(card_name: String, profile: String) -> Option<BtHeadsetProfile> {
    let _ = Command::new("pactl")
        .args(["set-card-profile", &card_name, &profile])
        .status()
        .await;
    fetch_bt_headset().await
}

pub fn bt_profile_subscription() -> Subscription<Option<BtHeadsetProfile>> {
    struct BtProfileSub;
    Subscription::run_with(std::any::TypeId::of::<BtProfileSub>(), |_| {
        stream::channel(
            8,
            |mut output: cosmic::iced::futures::channel::mpsc::Sender<Option<BtHeadsetProfile>>| async move {
                let mut last: Option<Option<BtHeadsetProfile>> = None;
                loop {
                    let current = fetch_bt_headset().await;
                    if last.as_ref() != Some(&current) {
                        last = Some(current.clone());
                        let _ = output.send(current).await;
                    }
                    tokio::time::sleep(Duration::from_secs(4)).await;
                }
            },
        )
    })
}
