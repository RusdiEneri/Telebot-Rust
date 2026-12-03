.PHONY: run test clippy fmt build-musl migrate docker-build

run:
	cargo run

test:
	cargo test

clippy:
	cargo clippy --all-targets -- -D warnings

fmt:
	cargo fmt --all -- --check

build-musl:
	cargo build --release --target x86_64-unknown-linux-musl

migrate:
	sqlx migrate run

docker-build:
	docker build -t telebot-rust:latest .

