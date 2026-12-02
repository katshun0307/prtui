mod adapters;
mod event;
mod ports;
mod runtime;
mod state;
mod update;

pub use event::Action;
pub use runtime::App;
pub use state::{AppState, ListRow, Screen, Tab};
/// ui の snapshot が会話ビュー, ラベル, review 依頼, Claude Code のセッションの選択画面, マージの確認画面を開いた状態を作るのに使う
#[cfg(test)]
pub use state::{ChatView, ClaudeMenu, ClaudePicker, LabelMenu, MergeMenu, ReviewerMenu};
pub use state::{PrPage, PrView};
