//! The conversation beside the paper: the project's ordinary chat, docked
//! next to the publication page, so someone can talk about the figures they
//! are looking at and have the assistant pick and place them.
//!
//! Nothing of the chat is drawn twice. The page only lends it a place, a
//! header and a first question; model, approvals and history work as ever.

use crate::app_support::{compose_icon, ComposerReferenceChip};
use crate::i18n::{t, Locale};
use leptos::*;

const OPEN_KEY: &str = "wisp.publication.chat";

fn storage() -> Option<web_sys::Storage> {
    web_sys::window().and_then(|window| window.local_storage().ok().flatten())
}

/// What the page and the conversation beside it tell each other.
#[derive(Clone, Copy)]
pub(crate) struct PaperChat {
    /// Wanted beside the page; kept for the next time the page opens.
    pub open: RwSignal<bool>,
    /// The project's conversation about its paper, once it is known.
    pub session: RwSignal<Option<String>>,
    /// The version of the paper the page shows.
    pub revision: RwSignal<Option<String>>,
    /// Grows when the assistant may have changed the paper or its results.
    pub changes: RwSignal<u64>,
    /// A result to attach once the conversation is there.
    pub about: RwSignal<Option<ComposerReferenceChip>>,
}

impl PaperChat {
    pub(crate) fn new() -> Self {
        let open = create_rw_signal(
            storage()
                .and_then(|storage| storage.get_item(OPEN_KEY).ok().flatten())
                .is_some_and(|value| value == "1"),
        );
        Self {
            open,
            session: create_rw_signal(None),
            revision: create_rw_signal(None),
            changes: create_rw_signal(0),
            about: create_rw_signal(None),
        }
    }

    pub(crate) fn set_open(&self, open: bool) {
        self.open.set(open);
        if let Some(storage) = storage() {
            let _ = if open {
                storage.set_item(OPEN_KEY, "1")
            } else {
                storage.remove_item(OPEN_KEY)
            };
        }
    }

    /// Opens the conversation with this result attached to the next message.
    pub(crate) fn ask_about(&self, result: ComposerReferenceChip) {
        self.about.set(Some(result));
        self.set_open(true);
    }
}

/// Shown above the chat while it is docked.
#[component]
pub(crate) fn PaperChatHead(
    locale: RwSignal<Locale>,
    ready: Memo<bool>,
    on_new: Callback<()>,
    on_expand: Callback<()>,
    on_close: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="paper-chat-head" data-testid="paper-chat-head">
            <strong>{move || t(locale.get(), "publication.chat.title")}</strong>
            {move || (!ready.get()).then(|| view! {
                <span role="status">{t(locale.get(), "publication.chat.opening")}</span>
            })}
            <div class="paper-chat-actions">
                {[
                    ("message-plus", "new", "publication.chat.new", on_new),
                    ("expand", "expand", "publication.chat.expand", on_expand),
                    ("close", "close", "publication.chat.close", on_close),
                ].into_iter().map(|(icon, action, label, run)| view! {
                    <button type="button" class="icon-btn" data-action=action
                        title=move || t(locale.get(), label)
                        aria-label=move || t(locale.get(), label)
                        disabled=move || action != "close" && !ready.get()
                        on:click=move |_| run.call(())>
                        {compose_icon(icon)}
                    </button>
                }).collect_view()}
            </div>
        </div>
    }
}

/// What an empty conversation beside the paper offers to ask first.
#[component]
pub(crate) fn PaperChatStart(locale: RwSignal<Locale>, on_pick: Callback<String>) -> impl IntoView {
    view! {
        <div class="paper-chat-start" data-testid="paper-chat-start">
            <h2>{move || t(locale.get(), "publication.chat.start")}</h2>
            <p>{move || t(locale.get(), "publication.chat.start_hint")}</p>
            {["pick", "review", "titles"].into_iter().map(|ask| view! {
                <button type="button" data-ask=ask
                    on:click=move |_| on_pick.call(
                        t(locale.get_untracked(), &format!("publication.chat.ask.{ask}.text")),
                    )>
                    {move || t(locale.get(), &format!("publication.chat.ask.{ask}"))}
                </button>
            }).collect_view()}
        </div>
    }
}
