//! The empty window before there is any server: the hosts of the user's SSH
//! configuration, to connect to or add as they are, and the form.

use rune::{El, ScrollPos, ScrollSpec, Transition, Tx, col, el, row, text};
use vela_core::{
    Auth,
    config::{self, Server},
    ssh_config::{self, Host},
};

use crate::{
    App,
    components::{
        button::{Variant, icon_text_button, small_icon_text_button},
        modal,
    },
    dev,
    icons::IconName,
    server_icons,
    theme::{Theme, type_},
    workspace::{Event, Workspace},
};

pub const ADD_ALL: &str = "first-run/add-all";
pub const ADD_SERVER: &str = "first-run/add-server";
const WIDTH: f32 = 460.;
const ROW_H: f32 = 44.;

#[derive(Default)]
pub struct FirstRun {
    /// None until the configuration has been read.
    pub hosts: Option<Vec<Host>>,
    /// The list's scroll offset, overflow and viewport height.
    scroll: [f32; 3],
}

/// The saved servers with the new ones, and the first of these.
pub struct Added {
    servers: Vec<Server>,
    first: Option<String>,
    connect: bool,
}

pub fn connect_key(alias: &str) -> String {
    format!("first-run/connect/{alias}")
}

/// Whether `servers` already have this host.
fn saved(servers: &[Server], new: &Server) -> bool {
    servers.iter().any(|server| {
        server.host == new.host
            && (matches!(server.auth, Auth::SshConfig { .. })
                || (server.user == new.user && server.port == new.port))
    })
}

impl Workspace {
    /// Reads the SSH configuration off the UI thread, while there is no server.
    pub fn load_ssh_hosts(&mut self) {
        if !self.servers.is_empty() {
            return;
        }
        let path = dev::ssh_config();
        self.inbox.spawn("ssh-config", move || {
            Event::SshHosts(
                path.map_or_else(Vec::new, |(config, home)| ssh_config::hosts(&config, &home)),
            )
        });
    }

    /// Saves the hosts that no server has yet, and connects to the first one.
    pub fn add_ssh_hosts(&mut self, hosts: Vec<Host>, connect: bool) {
        let Some(dir) = self.dir.clone() else { return };
        if self.saving || self.dialog.is_some() {
            return;
        }
        let mut servers = self.servers.clone();
        self.saving = true;
        self.inbox.spawn("save", move || {
            Event::SshHostsAdded((|| {
                let mut first = None;
                for host in hosts {
                    let mut server = host.server();
                    if saved(&servers, &server) {
                        continue;
                    }
                    server.id = Server::new_id()?;
                    first.get_or_insert_with(|| server.id.clone());
                    servers.push(server);
                }
                config::save(&dir, servers.clone())?;
                Ok(Added {
                    servers,
                    first,
                    connect,
                })
            })())
        });
    }

    pub fn ssh_hosts_added(&mut self, result: std::io::Result<Added>, tx: &mut Tx) {
        self.saving = false;
        let Ok(added) = result else {
            self.config_error = Some("Couldn't save servers.toml.");
            return;
        };
        self.config_error = None;
        self.servers = added.servers;
        if let Some(id) = added.first {
            self.select(&id);
            if added.connect {
                self.connect(&id, tx);
            }
        }
    }
}

/// None while there are servers, or before it is known that there are none.
pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    if ws.loading || ws.dir.is_none() || !ws.servers.is_empty() {
        return None;
    }
    let place = el()
        .key("first-run")
        .grow(1.)
        .w_full()
        .min_h(0.)
        .center()
        .child_exit(Transition::none());
    let Some(hosts) = &ws.first_run.hosts else {
        return Some(place);
    };
    let add_server = icon_text_button(
        ADD_SERVER,
        IconName::Plus,
        "Add Server",
        if hosts.is_empty() {
            Variant::Primary
        } else {
            Variant::Secondary
        },
        None,
        t,
    )
    .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_form(None, tx));
    let mut page = col()
        .key("first-run/page")
        .w_full()
        .max_w(WIDTH)
        .max_h_full()
        .min_h(0.)
        .gap(12.)
        .child(
            col()
                .gap(4.)
                .child(
                    text("Add your first server")
                        .font(type_::HEADING)
                        .color(t.text),
                )
                .child(
                    text("Vela connects with the OpenSSH already on this computer.")
                        .font(type_::BODY)
                        .color(t.secondary_text)
                        .wrap(),
                ),
        );
    page = if hosts.is_empty() {
        page.child(row().child(add_server))
    } else {
        page.child(host_list(ws, hosts, t)).child(
            row()
                .items_center()
                .justify_between()
                .gap(8.)
                .child(
                    text("Not in the list?")
                        .font(type_::BODY)
                        .color(t.secondary_text),
                )
                .child(add_server),
        )
    };
    Some(place.child(page))
}

fn host_list(ws: &Workspace, hosts: &[Host], t: &Theme) -> El {
    let mut header = row()
        .h(38.)
        .w_full()
        .pl(12.)
        .pr(8.)
        .gap(8.)
        .items_center()
        .justify_between()
        .fill(if t.glassy { t.hover } else { t.sidebar })
        .child(
            row()
                .gap(4.)
                .items_baseline()
                .child(
                    text(if hosts.len() == 1 {
                        "1 host in".to_owned()
                    } else {
                        format!("{} hosts in", hosts.len())
                    })
                    .font(type_::META)
                    .color(t.secondary_text),
                )
                .child(
                    text("~/.ssh/config")
                        .font(type_::MONO_META)
                        .color(t.secondary_text),
                ),
        );
    if hosts.len() > 1 {
        header = header.child(
            small_icon_text_button(ADD_ALL, IconName::Plus, "Add All", Variant::Secondary, t)
                .on_press(|s: &mut App| {
                    let hosts = s.ws.first_run.hosts.clone().unwrap_or_default();
                    s.ws.add_ssh_hosts(hosts, false);
                }),
        );
    }
    let list = col()
        .key("first-run/hosts")
        .w_full()
        .shrink()
        .min_h(0.)
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut App, pos: ScrollPos, _: &mut Tx| {
            s.ws.first_run.scroll = [pos.offset[1], pos.max[1], pos.viewport[1]];
        })
        .children(hosts.iter().map(|host| host_row(host, t)));
    col()
        .key("first-run/list")
        .w_full()
        .shrink()
        .min_h(ROW_H * 2.)
        .radius(8.)
        .border(1., t.border)
        .clip_rounded(8.)
        .child(header)
        .child(
            col().w_full().shrink().min_h(0.).child(list).children(
                modal::scroll_bar(ws.first_run.scroll, t)
                    .map(|bar| bar.pin(None, Some(2.), Some(4.), Some(4.))),
            ),
        )
}

fn host_row(host: &Host, t: &Theme) -> El {
    let connect = host.clone();
    row()
        .key(format!("first-run/host/{}", host.alias))
        .h(ROW_H)
        .w_full()
        .pl(12.)
        .pr(8.)
        .gap(8.)
        .items_center()
        .border_sides([1., 0., 0., 0.], t.border)
        .child(server_icons::view(None, 16.).color(t.text))
        .child(
            col()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .child(
                    text(&host.alias)
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(host.address())
                        .font(type_::META)
                        .color(t.secondary_text)
                        .truncate(),
                ),
        )
        .child(
            small_icon_text_button(
                connect_key(&host.alias),
                IconName::Plug,
                "Connect",
                Variant::Secondary,
                t,
            )
            .label(format!("Connect to {}", host.alias))
            .on_press(move |s: &mut App| s.ws.add_ssh_hosts(vec![connect.clone()], true)),
        )
}
