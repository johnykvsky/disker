.DEFAULT_GOAL := help
PREFIX ?= $(HOME)/.local
SHARE := $(PREFIX)/share

.PHONY: help run demo build test lint check install uninstall refresh clean

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z]+:.*## / { printf "  make %-9s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

run: ## Build and start the app
	cargo run

demo: ## Start the app with made-up drives, to try the buttons safely
	cargo build
	cargo run --example demo

build: ## Build the optimised app (target/release/disker)
	cargo build --release

test: ## Run the tests
	cargo test --locked

lint: ## Check formatting and common mistakes
	cargo fmt --all --check
	cargo clippy --all-targets --locked -- -D warnings

check: lint test ## What CI runs: do this before a push

install: build ## Add the app to your applications menu (no sudo needed)
	install -Dm755 target/release/disker $(PREFIX)/bin/disker
	install -Dm644 assets/disker.svg $(SHARE)/icons/hicolor/scalable/apps/disker.svg
	install -d $(SHARE)/applications
	sed 's|^Exec=.*|Exec=$(PREFIX)/bin/disker|' assets/disker.desktop > $(SHARE)/applications/disker.desktop
	@$(MAKE) --no-print-directory refresh

uninstall: ## Remove the installed app
	rm -f $(PREFIX)/bin/disker
	rm -f $(SHARE)/icons/hicolor/scalable/apps/disker.svg
	rm -f $(SHARE)/applications/disker.desktop
	@$(MAKE) --no-print-directory refresh

# Tells the desktop about the change. An icon cache is only updated if there is
# one, because a new one would hide icons that other programs add later.
refresh:
	@-update-desktop-database -q $(SHARE)/applications 2>/dev/null
	@-if [ -f $(SHARE)/icons/hicolor/icon-theme.cache ]; then gtk-update-icon-cache -qtf $(SHARE)/icons/hicolor; fi
	@-touch $(SHARE)/icons/hicolor 2>/dev/null

clean: ## Delete everything that was built
	cargo clean
