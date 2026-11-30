//! Windows builds leave the MCP server out: it needs Unix sockets and
//! signals. These inert stand-ins keep the workspace free of platform
//! conditions at every call site, and the header, menus and Settings show no
//! MCP controls.

use std::future::Future;

use gpui::{AnyElement, App, Context, Div, Pixels, Stateful, Window, div, prelude::*};

use super::Workspace;
use crate::theme::Theme;

pub(super) fn bind(_cx: &mut App) {}

pub(super) struct McpView;

impl McpView {
    pub(super) fn new(_cx: &mut Context<Workspace>) -> Self {
        Self
    }

    pub(super) fn is_open(&self) -> bool {
        false
    }
}

#[derive(Default)]
pub(super) struct Live(());

impl Live {
    pub(in crate::workspace) fn stop(&mut self) -> impl Future<Output = ()> + use<> {
        std::future::ready(())
    }
}

pub(super) struct McpHeaderStatus;

impl McpHeaderStatus {
    /// Empty, so the header reserves no width for the MCP button.
    pub(super) fn button_label(&self) -> String {
        String::new()
    }
}

impl Workspace {
    pub(super) fn load_mcp(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    pub(super) fn dev_open_mcp(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    pub(in crate::workspace) fn scan_mcp_harnesses(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    pub(super) fn mcp_header_status(&self, _id: &str) -> McpHeaderStatus {
        McpHeaderStatus
    }

    /// Hidden: it takes no space and adds no gap beside the Edits group.
    pub(super) fn mcp_action_group(
        &self,
        _id: &str,
        _agents: Option<Stateful<Div>>,
        _status: &McpHeaderStatus,
        _label_max: Pixels,
        _theme: Theme,
        _cx: &Context<Self>,
    ) -> Div {
        div().hidden()
    }

    pub(in crate::workspace) fn mcp_agent_header(
        &self,
        _theme: Theme,
        _window: &Window,
        _cx: &Context<Self>,
    ) -> Option<(Stateful<Div>, Pixels)> {
        None
    }

    /// Empty, but keeps the bottom padding the last Settings section carries.
    pub(in crate::workspace) fn mcp_section(&self, _theme: Theme, _cx: &Context<Self>) -> Div {
        div()
    }

    pub(super) fn render_mcp_dialog(
        &self,
        _theme: Theme,
        _cx: &Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    pub(in crate::workspace) fn mcp_live_overlay(
        &mut self,
        _theme: Theme,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    pub(super) fn close_mcp_settings_popup(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> bool {
        false
    }

    pub(in crate::workspace) fn close_mcp_denial(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> bool {
        false
    }

    pub(in crate::workspace) fn dismiss_mcp_activity(&mut self, _cx: &mut Context<Self>) {}

    pub(super) fn confirm_mcp(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    pub(super) fn cancel_mcp(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}
}
