//! UI state of a Listen Together session and how transport events move it.
//! Pure (no GTK, no network) so it can be unit tested.

use tonearm_core::live::net::{LiveEvent, PathSnapshot};
use tonearm_core::live::proto::{EndReason, RejectReason};
use tonearm_core::live::session::{GuestEvent, GuestLink, GuestLinkInfo, LinkState};

use crate::i18n::{tr, trf};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Phase {
    #[default]
    Idle,
    /// Host: opening the endpoint.
    Starting,
    Hosting { url: String, guests: Vec<String> },
    /// Guest: dialing the host.
    Joining,
    Listening { host: String },
    Reconnecting { host: String },
    /// The session is over; the panel shows why until dismissed.
    Ended(Ended),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    /// The host closed it.
    Closed,
    /// The host went silent.
    Lost,
    /// Never got in: the host is down or the invitation is stale.
    Unreachable,
    Rejected(RejectReason),
    /// Could not start or join (the error itself goes to the log).
    Failed,
}

impl Phase {
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Idle | Self::Ended(_))
    }
    pub fn is_guest(&self) -> bool {
        matches!(self, Self::Joining | Self::Listening { .. } | Self::Reconnecting { .. })
    }
    pub fn is_host(&self) -> bool {
        matches!(self, Self::Starting | Self::Hosting { .. })
    }
}

/// The phase after `ev`, or `None` when it does not change.
/// Events arriving after the session ended locally are ignored.
pub fn apply_event(phase: &Phase, ev: &LiveEvent) -> Option<Phase> {
    match (phase, ev) {
        (Phase::Hosting { url, guests }, LiveEvent::Guests(list)) => {
            let names: Vec<String> = list.iter().map(|g| g.name.clone()).collect();
            (names != *guests).then(|| Phase::Hosting { url: url.clone(), guests: names })
        }
        (p, LiveEvent::Guest(GuestEvent::Joined { host_name })) if p.is_guest() => Some(Phase::Listening { host: host_name.clone() }),
        (p, LiveEvent::Guest(GuestEvent::Rejected(r))) if p.is_guest() => Some(Phase::Ended(Ended::Rejected(*r))),
        (p, LiveEvent::Guest(GuestEvent::Ended(reason))) if p.is_guest() => Some(match reason {
            EndReason::HostEnded => Phase::Ended(Ended::Closed),
            EndReason::Left => Phase::Idle,
            EndReason::HostLost | EndReason::Other => Phase::Ended(Ended::Lost),
            EndReason::Unreachable => Phase::Ended(Ended::Unreachable),
        }),
        (Phase::Listening { host }, LiveEvent::Reconnecting) => Some(Phase::Reconnecting { host: host.clone() }),
        _ => None,
    }
}

/// The other side is out of reach, so user playback controls pause on both
/// ends until it is back. Never outside a session and never for a host still
/// waiting for its first guest; independent of guest control.
pub fn peer_offline(phase: &Phase, peers_unreachable: bool, online: bool) -> bool {
    match phase {
        Phase::Reconnecting { .. } => true,
        Phase::Listening { .. } => !online,
        Phase::Hosting { guests, .. } => peers_unreachable || (!online && !guests.is_empty()),
        _ => false,
    }
}

/// Message shown when a session is over.
pub fn ended_message(e: &Ended) -> String {
    match e {
        Ended::Closed => tr("The host ended the session"),
        Ended::Lost => tr("Lost connection to the host"),
        Ended::Unreachable => tr("Could not reach the host. The session may have ended, or the invitation is out of date."),
        Ended::Rejected(RejectReason::Full) => tr("This session is full"),
        Ended::Rejected(RejectReason::IncompatibleVersion) => tr("The host uses another version of the app. Update both apps and try again."),
        Ended::Rejected(RejectReason::BadSecret | RejectReason::Other) => tr("This invitation is no longer valid"),
        Ended::Failed => tr("Could not connect. Check your network and try again."),
    }
}

/// One-line status for the panel header.
pub fn status_text(p: &Phase) -> String {
    match p {
        Phase::Idle => tr("Listen to the same music in sync, each with your own TIDAL account"),
        Phase::Starting => tr("Starting session…"),
        Phase::Hosting { guests, .. } if guests.is_empty() => tr("Waiting for listeners"),
        Phase::Hosting { guests, .. } => crate::i18n::trn("%d listener", "%d listeners", i64::try_from(guests.len()).unwrap_or(i64::MAX), &[&guests.len()]),
        Phase::Joining => tr("Joining…"),
        Phase::Listening { host } => trf("Listening with %s", &[host]),
        Phase::Reconnecting { .. } => tr("Reconnecting…"),
        Phase::Ended(_) => tr("Session ended"),
    }
}

/// What the session's link is doing, for the panel's Connection rows.
#[derive(Debug, Clone, PartialEq)]
pub enum Connection {
    Guest { path: Option<PathSnapshot>, clock_offset_ms: Option<i64>, clock_rtt_ms: Option<i64>, link: GuestLink },
    Host(Vec<GuestLinkInfo>),
}

/// (label, value) rows of the Connection section.
pub fn connection_rows(c: &Connection) -> Vec<(String, String)> {
    match c {
        Connection::Guest { path, clock_offset_ms, clock_rtt_ms, link } => {
            let state = match link.state {
                LinkState::Joining => tr("Joining"),
                LinkState::Connected => tr("Connected"),
                LinkState::Rejoining => tr("Rejoining"),
                LinkState::Reconnecting { down_ms } => trf("Reconnecting for %s", &[&secs(down_ms)]),
                LinkState::Ended => tr("Ended"),
            };
            let path = match path {
                None => "–".to_owned(),
                Some(p) => format!("{}, RTT {} ms", if p.relay { tr("Relay") } else { tr("Direct") }, p.rtt_ms),
            };
            let clock = match (clock_rtt_ms, clock_offset_ms) {
                (Some(rtt), Some(offset)) => format!("RTT {rtt} ms, offset {offset} ms"),
                _ => tr("Calibrating"),
            };
            let sync = match link.drift_ms {
                None => "–".to_owned(),
                Some(ms) if ms > 0 => trf("+%s ms ahead", &[&ms]),
                Some(ms) if ms < 0 => trf("%s ms behind", &[&ms]),
                Some(_) => "0 ms".to_owned(),
            };
            vec![
                (tr("State"), state),
                (tr("Path"), path),
                (tr("Last heard"), trf("%s ago", &[&secs(link.heard_ago_ms)])),
                (tr("Clock"), clock),
                (tr("Sync"), sync),
                (tr("Reconnects"), link.reconnects.to_string()),
            ]
        }
        Connection::Host(links) => links
            .iter()
            .map(|g| {
                let reach = if g.reachable { tr("Reachable") } else { tr("Unreachable") };
                (g.name.clone(), trf("%s, heard %s ago", &[&reach, &secs(g.heard_ago_ms)]))
            })
            .collect(),
    }
}

/// "0.4 s" under 10 s, then whole seconds, then minutes.
fn secs(ms: i64) -> String {
    let ms = ms.max(0);
    if ms < 10_000 {
        format!("{}.{} s", ms / 1000, ms % 1000 / 100)
    } else if ms < 60_000 {
        format!("{} s", ms / 1000)
    } else {
        format!("{} min {} s", ms / 60_000, ms / 1000 % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_core::live::session::GuestInfo;

    fn hosting(guests: &[&str]) -> Phase {
        Phase::Hosting { url: "sdat://join/x".into(), guests: guests.iter().map(ToString::to_string).collect() }
    }

    #[test]
    fn host_guest_list_follows_events() {
        let ev = LiveEvent::Guests(vec![GuestInfo { peer: "p1".into(), name: "Ana".into() }]);
        assert_eq!(apply_event(&hosting(&[]), &ev), Some(hosting(&["Ana"])));
        assert_eq!(apply_event(&hosting(&["Ana"]), &ev), None);
        assert_eq!(apply_event(&hosting(&["Ana"]), &LiveEvent::Guests(vec![])), Some(hosting(&[])));
    }

    #[test]
    fn guest_lifecycle() {
        let joined = LiveEvent::Guest(GuestEvent::Joined { host_name: "Ana".into() });
        let listening = Phase::Listening { host: "Ana".into() };
        assert_eq!(apply_event(&Phase::Joining, &joined), Some(listening.clone()));
        assert_eq!(apply_event(&listening, &LiveEvent::Reconnecting), Some(Phase::Reconnecting { host: "Ana".into() }));
        assert_eq!(apply_event(&Phase::Reconnecting { host: "Ana".into() }, &joined), Some(listening.clone()));
        let end = LiveEvent::Guest(GuestEvent::Ended(EndReason::HostEnded));
        assert_eq!(apply_event(&listening, &end), Some(Phase::Ended(Ended::Closed)));
        let lost = LiveEvent::Guest(GuestEvent::Ended(EndReason::HostLost));
        assert_eq!(apply_event(&listening, &lost), Some(Phase::Ended(Ended::Lost)));
        let never_joined = LiveEvent::Guest(GuestEvent::Ended(EndReason::Unreachable));
        assert_eq!(apply_event(&Phase::Joining, &never_joined), Some(Phase::Ended(Ended::Unreachable)));
    }

    #[test]
    fn rejection_ends_the_session() {
        let ev = LiveEvent::Guest(GuestEvent::Rejected(RejectReason::Full));
        assert_eq!(apply_event(&Phase::Joining, &ev), Some(Phase::Ended(Ended::Rejected(RejectReason::Full))));
    }

    #[test]
    fn leaving_returns_to_idle() {
        let ev = LiveEvent::Guest(GuestEvent::Ended(EndReason::Left));
        assert_eq!(apply_event(&Phase::Listening { host: "Ana".into() }, &ev), Some(Phase::Idle));
    }

    #[test]
    fn late_events_are_ignored() {
        let end = LiveEvent::Guest(GuestEvent::Ended(EndReason::HostEnded));
        assert_eq!(apply_event(&Phase::Idle, &end), None);
        assert_eq!(apply_event(&Phase::Ended(Ended::Lost), &end), None);
        assert_eq!(apply_event(&Phase::Idle, &LiveEvent::Guests(vec![])), None);
        assert_eq!(apply_event(&hosting(&[]), &end), None);
        assert_eq!(apply_event(&Phase::Joining, &LiveEvent::Reconnecting), None);
    }

    #[test]
    fn roles() {
        assert!(hosting(&[]).is_host() && hosting(&[]).is_active());
        assert!(Phase::Joining.is_guest());
        assert!(!Phase::Ended(Ended::Failed).is_active());
        assert!(!Phase::Idle.is_guest() && !Phase::Idle.is_host());
    }

    #[test]
    fn offline_outside_a_session_never_locks() {
        for p in [Phase::Idle, Phase::Starting, Phase::Joining, Phase::Ended(Ended::Lost)] {
            assert!(!peer_offline(&p, true, false), "{p:?}");
        }
    }

    #[test]
    fn host_waiting_for_its_first_guest_stays_unlocked_offline() {
        assert!(!peer_offline(&hosting(&[]), false, false));
    }

    #[test]
    fn host_locks_while_a_guest_is_unreachable() {
        assert!(peer_offline(&hosting(&[]), true, true), "a dropped guest in reconnect grace");
        assert!(peer_offline(&hosting(&["Ana"]), false, false));
        assert!(!peer_offline(&hosting(&["Ana"]), false, true));
    }

    #[test]
    fn guest_locks_while_reconnecting_or_offline() {
        let host = "Ana".to_string();
        assert!(peer_offline(&Phase::Reconnecting { host: host.clone() }, false, true));
        assert!(peer_offline(&Phase::Listening { host: host.clone() }, false, false));
        assert!(!peer_offline(&Phase::Listening { host }, false, true));
    }

    #[test]
    fn messages_are_not_empty() {
        for e in [Ended::Closed, Ended::Lost, Ended::Unreachable, Ended::Failed, Ended::Rejected(RejectReason::Full), Ended::Rejected(RejectReason::BadSecret), Ended::Rejected(RejectReason::IncompatibleVersion)] {
            assert!(!ended_message(&e).is_empty());
        }
        assert_eq!(status_text(&Phase::Listening { host: "Ana".into() }), "Listening with Ana");
    }

    #[test]
    fn connection_rows_read_the_link() {
        let link = GuestLink { state: LinkState::Reconnecting { down_ms: 12_400 }, heard_ago_ms: 400, reconnects: 3, drift_ms: Some(-250) };
        let rows = connection_rows(&Connection::Guest { path: Some(PathSnapshot { relay: true, rtt_ms: 80 }), clock_offset_ms: None, clock_rtt_ms: None, link });
        let value = |label: &str| rows.iter().find(|(l, _)| l == label).map(|(_, v)| v.as_str());
        assert_eq!(value("State"), Some("Reconnecting for 12 s"));
        assert_eq!(value("Path"), Some("Relay, RTT 80 ms"));
        assert_eq!(value("Last heard"), Some("0.4 s ago"));
        assert_eq!(value("Clock"), Some("Calibrating"));
        assert_eq!(value("Sync"), Some("-250 ms behind"));
        assert_eq!(value("Reconnects"), Some("3"));

        let host = connection_rows(&Connection::Host(vec![GuestLinkInfo { peer: "p".into(), name: "Ana".into(), reachable: false, heard_ago_ms: 75_000 }]));
        assert_eq!(host, vec![("Ana".to_owned(), "Unreachable, heard 1 min 15 s ago".to_owned())]);
    }
}
