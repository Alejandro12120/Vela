//! Settings → Interface: the server list's rows, MCP access in the header and
//! the frosted glass.

use rune::{El, Tx};
use vela_core::settings::{McpHeader, ServerListStyle, Settings};
use vela_mcp_host::model::McpHeaderStatus;

use super::{
    field::{group, row_with, section},
    glass,
};
use crate::{App, components::segmented::segmented, theme::Theme, workspace::Workspace};

pub const SERVER_LIST: &str = "settings/server-list";
pub const MCP_HEADER: &str = "settings/mcp-header";

const STYLES: [ServerListStyle; 2] = [ServerListStyle::Detailed, ServerListStyle::Compact];
const MCP: [McpHeader; 3] = [McpHeader::Always, McpHeader::Active, McpHeader::Never];

/// Whether a server's header shows its MCP access. The Agents button,
/// approvals and activity never depend on this.
pub fn mcp_in_header(setting: McpHeader, status: &McpHeaderStatus) -> bool {
    match setting {
        McpHeader::Always => true,
        McpHeader::Active => !status.is_off(),
        McpHeader::Never => false,
    }
}

impl Workspace {
    /// [`mcp_in_header`] with the saved setting.
    pub fn shows_mcp(&self, status: &McpHeaderStatus) -> bool {
        mcp_in_header(self.settings.mcp_header, status)
    }

    fn change_setting(&mut self, change: impl FnOnce(&mut Settings)) {
        let mut next = self.settings.clone();
        change(&mut next);
        if next != self.settings {
            self.save_settings(next);
        }
    }
}

pub fn view(ws: &Workspace, t: &Theme) -> El {
    let style = ws.settings.server_list;
    let mcp = ws.settings.mcp_header;
    section()
        .child(
            group(
                vec![
                    row_with(
                        "Server List",
                        Some("Detailed adds each server's address on a second line."),
                        segmented(
                            SERVER_LIST,
                            "Server List",
                            &[("Detailed", None), ("Compact", None)],
                            STYLES.iter().position(|option| *option == style),
                            t,
                            |s: &mut App, index, _: &mut Tx| {
                                s.ws.change_setting(|next| next.server_list = STYLES[index]);
                            },
                        ),
                        t,
                    ),
                    row_with(
                        "MCP Access in the Header",
                        Some("Active means that agents can use the server."),
                        segmented(
                            MCP_HEADER,
                            "MCP Access in the Header",
                            &[
                                ("Always", None),
                                ("Only When Active", None),
                                ("Never", None),
                            ],
                            MCP.iter().position(|option| *option == mcp),
                            t,
                            |s: &mut App, index, _: &mut Tx| {
                                s.ws.change_setting(|next| next.mcp_header = MCP[index]);
                            },
                        ),
                        t,
                    ),
                ],
                t,
            )
            .key("settings/interface"),
        )
        .children(glass::view(ws, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_shows_mcp_as_the_setting_says() {
        use McpHeaderStatus::*;
        for (status, active) in [
            (Profile("Read Only".into()), true),
            (GloballyOff, false),
            (ServerOff, false),
            (ProfileUnavailable, false),
            (ConfigUnavailable, false),
        ] {
            assert!(mcp_in_header(McpHeader::Always, &status), "{status:?}");
            assert_eq!(mcp_in_header(McpHeader::Active, &status), active);
            assert!(!mcp_in_header(McpHeader::Never, &status), "{status:?}");
        }
    }
}
