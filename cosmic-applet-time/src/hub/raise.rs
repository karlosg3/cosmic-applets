//! Brings a media player's window to the front.
//!
//! On Wayland most players accept the MPRIS `Raise` call but can't focus their
//! own window without an activation token, so ask the compositor to do it.

use std::time::{Duration, Instant};

use anyhow::Context;
use cosmic::cctk::{
    self,
    cosmic_protocols::toplevel_management::v1::client::zcosmic_toplevel_manager_v1,
    sctk::{
        self,
        registry::{ProvidesRegistryState, RegistryState},
        seat::{Capability, SeatHandler, SeatState},
    },
    toplevel_info::{ToplevelInfoHandler, ToplevelInfoState},
    toplevel_management::{ToplevelManagerHandler, ToplevelManagerState},
    wayland_client::{
        Connection, QueueHandle, WEnum, globals::registry_queue_init, protocol::wl_seat::WlSeat,
    },
    wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
};

const WINDOW_TIMEOUT: Duration = Duration::from_secs(1);

struct AppData {
    registry_state: RegistryState,
    seat_state: SeatState,
    toplevel_info_state: ToplevelInfoState,
    toplevel_manager_state: ToplevelManagerState,
}

/// Whether a window's `app_id` belongs to the player called `name`. Also accepts
/// reverse-DNS ids, e.g. `com.spotify.Client` for `spotify`.
fn matches(app_id: &str, name: &str) -> bool {
    !name.is_empty()
        && (app_id.eq_ignore_ascii_case(name)
            || app_id.split('.').any(|s| s.eq_ignore_ascii_case(name))
            || name.split('.').any(|s| s.eq_ignore_ascii_case(app_id)))
}

/// Activates the first window that matches one of `names`, in order of preference.
/// Returns `false` if there is none. Blocks on the Wayland connection.
pub fn activate_window(names: &[String]) -> anyhow::Result<bool> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<AppData>(&conn)?;
    let qh = queue.handle();
    let registry_state = RegistryState::new(&globals);
    let mut data = AppData {
        seat_state: SeatState::new(&globals, &qh),
        toplevel_info_state: ToplevelInfoState::try_new(&registry_state, &qh)
            .context("toplevel info protocol unavailable")?,
        toplevel_manager_state: ToplevelManagerState::try_new(&registry_state, &qh)
            .context("toplevel management protocol unavailable")?,
        registry_state,
    };

    // The compositor sends the window list some time after the globals are bound,
    // so keep checking until the player shows up.
    let deadline = Instant::now() + WINDOW_TIMEOUT;
    let toplevel = loop {
        queue.roundtrip(&mut data)?;
        let found = names.iter().find_map(|name| {
            data.toplevel_info_state
                .toplevels()
                .find(|info| matches(&info.app_id, name))
                .and_then(|info| info.cosmic_toplevel.clone())
        });
        if let Some(toplevel) = found {
            break toplevel;
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let seat = data.seat_state.seats().next().context("no seat")?;
    data.toplevel_manager_state
        .manager
        .activate(&toplevel, &seat);
    queue.roundtrip(&mut data)?;
    Ok(true)
}

impl ProvidesRegistryState for AppData {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    sctk::registry_handlers!();
}

impl SeatHandler for AppData {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        _: Capability,
    ) {
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        _: Capability,
    ) {
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl ToplevelInfoHandler for AppData {
    fn toplevel_info_state(&mut self) -> &mut ToplevelInfoState {
        &mut self.toplevel_info_state
    }

    fn new_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ExtForeignToplevelHandleV1,
    ) {
    }

    fn update_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ExtForeignToplevelHandleV1,
    ) {
    }

    fn toplevel_closed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ExtForeignToplevelHandleV1,
    ) {
    }
}

impl ToplevelManagerHandler for AppData {
    fn toplevel_manager_state(&mut self) -> &mut ToplevelManagerState {
        &mut self.toplevel_manager_state
    }

    fn capabilities(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: Vec<WEnum<zcosmic_toplevel_manager_v1::ZcosmicToplelevelManagementCapabilitiesV1>>,
    ) {
    }
}

sctk::delegate_seat!(AppData);
sctk::delegate_registry!(AppData);
cctk::delegate_toplevel_info!(AppData);
cctk::delegate_toplevel_manager!(AppData);

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn matches_app_ids() {
        assert!(matches("spotify", "Spotify"));
        assert!(matches("com.spotify.Client", "spotify"));
        assert!(matches("firefox", "org.mozilla.firefox"));
        assert!(!matches("", "spotify"));
        assert!(!matches("spotify", ""));
        assert!(!matches("com.system76.CosmicFiles", "spotify"));
    }
}
