use teloxide::dispatching::{UpdateFilterExt, UpdateHandler};
use teloxide::prelude::*;

pub mod commands;
pub mod handlers;
pub mod streaming;

pub fn build_dispatcher_schema() -> UpdateHandler<anyhow::Error> {
    Update::filter_message()
        .branch(
            dptree::entry()
                .filter_command::<commands::BotCommand>()
                .endpoint(commands::handle_command),
        )
        .branch(
            Message::filter_text().endpoint(handlers::handle_message),
        )
}

