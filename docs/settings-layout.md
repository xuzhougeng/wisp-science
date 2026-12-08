# Settings layout

Settings use a bounded content column, compact controls and content-sized cards.
Wide windows show related collections side by side; narrower windows stack them
under the same page heading. These layouts use the existing light/dark palettes.

The sidebar groups the pages by purpose:

| Group | Pages |
| --- | --- |
| Preferences / 通用 | General, Appearance, Session |
| Agent / 智能体 | Models, Specialists, Memory, Permissions, Hooks |
| Extensions / 能力扩展 | Skills, Workflows, Quick actions, Plugins, Browser, Connections, Credentials |
| Runtime & data / 运行与数据 | Environments (运行环境), Storage, Sync & Remote, Network, Usage |

Each page owns one concern, and a setting lives on the page that names it:

- **General** keeps only language, notifications and sound, and updates.
- **Appearance** includes the desktop pet; there is no separate Pet page, and
  an old `pet` deep link opens Appearance.
- **Session** starts with **Input & startup**: the send shortcut, the
  selection popup, and resuming the last conversation.
- **Permissions** and **Hooks** sit with the agent because both constrain what
  it does; **Credentials** (literature and data service keys) sits beside the
  tools that use them.
- **Environments / 运行环境** holds everything about where analyses run, top to
  bottom: the default analysis environment; **This computer / 本机** (local
  and, on Windows, imported WSL distributions); **SSH servers / SSH 服务器**
  (add, import from `~/.ssh/config`, probe, edit, remove, and trusted host
  pairs); and the local tool paths. There is no separate Servers page: an old
  `servers` deep link, and SSH shortcuts elsewhere in the app (connectivity
  checks, editing a host), open Environments.
- **Storage** holds the workspace folder and decentralized project storage
  above the disk usage breakdown.
- **Sync & Remote** (formerly Remote Access) holds manual project sync and the
  message/device channels.
- **Usage** ends with performance diagnostics.

Group headings describe purpose, not persistence scope. Each page keeps its
existing app-wide or project-specific behavior. Search settings filters these
entries using Chinese/English page names, group names and common aliases such as
`API Key`, `font`, `SSH`, and `MCP`. Searching does not navigate away from the open
page or discard its form. Clear the search to restore every entry. Short desktop
windows keep vertical sidebar scrolling; narrow windows retain horizontal navigation.

Every page shares one header: the same title size, starting on the page's
content edge, with the rule under it spanning the content rather than the wider
header box. A page that changes its inset or width (Models, Workflows) changes
the header with it, so the title never shifts against the content below.

The Models overview uses a narrower, aligned content column and localized
capability labels. **Set as default / 设为默认模型** applies immediately and marks
one HTTP profile as **Default / 当前默认** for new conversations. Existing
conversations keep their selected model. The overview has no Save/Cancel footer;
add/edit forms retain their own Save/Cancel actions. A failed default change shows
an error and preserves the previous selection so it can be retried.

| Page | Organization | Applying changes |
| --- | --- | --- |
| Models → Subscription accounts | Alongside API models and ACP Agents; separate ChatGPT and SuperGrok account cards with multiple models each | Save account authorization separately, then add models by ID and alias only; default selection applies immediately |
| General | Language, then notifications and updates | Each control saves on change |
| Session | Input and startup, run limits, context management, follow-up interaction | Toggles and selects save on change; number fields save when they lose focus; the automatic continuation limit is editable when automatic continuation is enabled |
| Storage | Workspace folder and decentralized storage, then disk usage | The folder saves when the field loses focus and applies after restart; the toggle saves on change |
| Appearance | Theme and font controls beside a live text/code preview | Changes apply immediately; expand Custom theme to paste, import or clear CSS |
| Memory | Project notes and global habits in adjacent cards | Existing note/habit actions apply individually; the project picker keeps its existing scope |
| Sync & Remote | Project synchronization and messages/devices in adjacent cards | Synchronization fields save on change (text fields when they lose focus); each channel retains its own configuration |
| Browser | Browser behavior followed by block/prefer list cards | Existing controls save immediately |
| Specialists | Built-in and custom lists follow their content height | Existing create/edit actions are unchanged |
| Hooks | Default hooks, command hooks, then the active project's `.wisp/hooks.json` ([hooks.md](hooks.md)) | Toggles and thresholds apply immediately; a command hook saves with its form; project trust applies on click |

Preferences stored in the app settings (General, Session, Appearance's pet,
Storage, Sync & Remote) have no Save or Cancel button. A control commits when
it changes; a text or number field commits when it loses focus or on Enter. A
commit made while a save is still running is folded into one follow-up save of
the latest values. Each such page shows one status line: a confirmation, or the
backend's validation error (for example a relative workspace folder), which
stays until a later change saves successfully. Forms that create or edit an
item (models, network routes, credentials, local tool paths) keep their own
Save button.

Memory, browser and specialist lists no longer reserve an empty fraction of the
window when they contain only a few items. Sync & Remote has one page scroll area,
so the synchronization card and channel cards remain reachable. Opening a
channel hides the synchronization card; Back or Escape returns to the overview.

The appearance preview uses the selected UI and monospace fonts and font sizes.
Collapsing Custom theme does not remove or disable saved CSS. The existing CSS
sanitization rules remain in effect.
With a large UI font in a short window, the main sidebar's navigation can scroll
so its Settings footer remains reachable.

## Manual smoke checks

1. In English and Chinese, check the four sidebar groups. Search `SSH` and
   confirm only Servers matches; search `宠物` and confirm Appearance matches. Search `API Key`,
   `font` and an unmatched term, then clear the search. Verify that filtering
   preserves the open form. In a short window, scroll to Usage and back.
2. In Models, set another default, return to the app and reopen Settings. Confirm
   the default persists without a Save action and existing conversations retain
   their model. Open an edit form and press Escape immediately: only the form
   closes. Check localized tabs/badges and no horizontal content overflow in a
   narrow window.
3. In English and Chinese, open General, Session, Appearance, Memory, Browser and
   Sync & Remote at a wide window size, then narrow the window. Confirm the cards
   stack and fields/actions stay reachable without horizontal page scrolling.
4. In Session, turn automatic continuation on, edit its limit and press Tab. Close
   Settings without any Save step, reopen the page and verify the saved values.
   Turn it off and confirm the limit is disabled. In Storage, enter a relative
   workspace folder and press Tab: the error appears and nothing else is lost;
   fix the path and confirm the status turns into a confirmation.
5. In Appearance, change light/dark mode, palette, UI font and code font. Confirm
   the live preview changes. Expand Custom theme, paste/import CSS, collapse and
   reopen it, then clear it. Confirm persistence after reopening Settings.
6. In Memory, choose another project, open/edit a note and add/edit a global habit.
   Confirm that the project picker and Escape behavior still preserve their scopes.
7. In Sync & Remote, edit synchronization settings and leave each field. Open each
   channel and press Escape immediately: return to the two-card overview without
   closing Settings. Check both a relay URL and a shared-folder path.
8. Add and remove browser block/prefer rules. Verify both lists stay close to
   their headings when empty and scroll with the page when populated.

Playwright covers the layout with a mocked Tauri bridge. This verifies rendering
and invoke contracts; it does not verify real channel connections, OS keyrings,
native folder dialogs or multi-device synchronization.

## Screenshots

The following screenshots show the implemented UI with sample data from the
mocked Tauri bridge, rather than the earlier generated design proposals.

### Session

![Session preferences](assets/settings-layout/conversation.png)

### Appearance

![Appearance controls and live preview](assets/settings-layout/appearance.png)

### Memory

![Project memory and global habits](assets/settings-layout/memory.png)

### Sync & Remote

![Project sync and channels](assets/settings-layout/remote-access.png)

9. In Models → Subscription accounts, start sign-in and press Escape immediately: return to the
   subscription page while Settings stays open. Switch to General during a pending
   challenge and confirm the old attempt cannot reopen the form. Check browser
   and device-code flows for ChatGPT and xAI, a failed save and a retry. Save an
   account without creating a model; add two models with distinct aliases and
   confirm add/edit only offers model ID and alias. Confirm API
   counts/lists/protocol choices exclude subscription models while the conversation
   model picker still includes them. A real-account smoke test must also verify
   a model request after sign-in; mocked success does not establish network access.
