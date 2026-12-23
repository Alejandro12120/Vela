//! The window without servers: the hosts of a fixture SSH configuration.

use std::path::Path;

use rune::Runtime;
use vela_core::{Auth, config};

use crate::{
    App, dev,
    first_run::{ADD_ALL, ADD_SERVER, connect_key},
    tests::{click_at, frames, runtime, server, settle},
    workspace::Dialog,
};

const CONFIG: &str = "\
Host web-prod
    HostName 203.0.113.10
    User deploy
    Port 2222
Host db staging
    ProxyJump web-prod
Host *
    User ana
";

fn open(dir: &Path, servers: Vec<config::Server>) -> Runtime<App> {
    let path = dir.join("ssh_config");
    std::fs::write(&path, CONFIG).unwrap();
    dev::TEST_SSH_CONFIG.with(|config| *config.borrow_mut() = Some(path));
    let empty = servers.is_empty();
    let mut rt = runtime(dir, servers);
    if empty {
        settle(&mut rt, |app| app.ws.first_run.hosts.is_some());
    }
    rt
}

fn click(rt: &mut Runtime<App>, key: &str) {
    let at = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    click_at(rt, at);
}

fn names(dir: &Path) -> Vec<String> {
    let servers = config::load(dir).unwrap();
    servers.into_iter().map(|server| server.name).collect()
}

#[test]
fn a_host_is_saved_by_its_alias_and_selected() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path(), Vec::new());
    click(&mut rt, &connect_key("db"));
    settle(&mut rt, |app| !app.ws.saving);
    let servers = config::load(dir.path()).unwrap();
    assert_eq!(servers.len(), 1);
    assert_eq!((&*servers[0].name, &*servers[0].host), ("db", "db"));
    assert!(matches!(servers[0].auth, Auth::SshConfig { .. }));
    assert_eq!(rt.state.ws.selected.as_ref(), Some(&servers[0].id));
    // The page gives way to the server.
    assert!(rt.find(&connect_key("db")).is_none());
}

#[test]
fn add_all_saves_each_host_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path(), Vec::new());
    click(&mut rt, ADD_ALL);
    settle(&mut rt, |app| !app.ws.saving);
    assert_eq!(names(dir.path()), ["web-prod", "db", "staging"]);
    // The same hosts again, as from a click that was already on its way.
    rt.update(|s: &mut App, _| {
        let hosts = s.ws.first_run.hosts.clone().unwrap();
        s.ws.add_ssh_hosts(hosts, false);
    });
    settle(&mut rt, |app| !app.ws.saving);
    assert_eq!(names(dir.path()).len(), 3);
}

#[test]
fn a_server_can_be_added_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path(), Vec::new());
    click(&mut rt, ADD_SERVER);
    assert!(matches!(rt.state.ws.dialog, Some(Dialog::Form(_))));
}

#[test]
fn the_configuration_is_read_only_without_servers() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path(), vec![server("a", "Alpha", false)]);
    frames(&mut rt, 10);
    assert!(rt.state.ws.first_run.hosts.is_none());
    assert!(rt.find(ADD_SERVER).is_none());
}
