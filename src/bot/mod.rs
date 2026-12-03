use teloxide::dispatching::{UpdateFilterExt, UpdateHandler};
use teloxide::prelude::*;

pub mod callbacks;
pub mod commands;
pub mod group;
pub mod handlers;
pub mod inline;
pub mod streaming;

pub fn build_dispatcher_schema() -> UpdateHandler<anyhow::Error> {
    dptree::entry()
        .branch(
            Update::filter_message()
                .branch(Message::filter_new_chat_members().endpoint(group::handle_new_members))
                .branch(
                    dptree::entry()
                        .filter_command::<commands::BotCommand>()
                        .endpoint(commands::handle_command),
                )
                .branch(Message::filter_text().endpoint(handlers::handle_message)),
        )
        .branch(Update::filter_callback_query().endpoint(callbacks::handle_callback))
        .branch(Update::filter_inline_query().endpoint(inline::handle_inline_query))
}
