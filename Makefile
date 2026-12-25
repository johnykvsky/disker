# Installs for the current user by default. For everyone:
#   make build && sudo make install PREFIX=/usr/local
CARGO  ?= cargo
PREFIX ?= $(HOME)/.local
BIN    := target/release/disker
BINDIR  := $(DESTDIR)$(PREFIX)/bin
APPDIR  := $(DESTDIR)$(PREFIX)/share/applications
HICOLOR := $(DESTDIR)$(PREFIX)/share/icons/hicolor

# Under sudo, HOME is root's: the default PREFIX would install into /root/.local.
define not_root_home
	@if [ "$$(id -u)" = 0 ] && [ "$(origin PREFIX)" = file ]; then \
		echo "as root, give PREFIX: sudo make $@ PREFIX=/usr/local (or run make $@ without sudo)"; exit 1; fi
endef

# Builds first, but never as root: that would leave root-owned files in target/.
define build_unless_root
	@if [ "$$(id -u)" != 0 ]; then $(MAKE) --no-print-directory build; \
	elif [ ! -x $(BIN) ]; then echo "$(BIN) not found: run 'make build' first, without sudo"; exit 1; fi
endef

# Tells the desktop about the change. Skipped for staged installs. An icon cache
# is only updated if there is one: a new one would hide icons added later.
define refresh
	@if [ -z "$(DESTDIR)" ]; then \
		update-desktop-database -q "$(APPDIR)" 2>/dev/null; \
		if [ -f "$(HICOLOR)/icon-theme.cache" ]; then gtk-update-icon-cache -qtf "$(HICOLOR)"; fi; \
		touch "$(HICOLOR)" 2>/dev/null; \
	fi; true
endef

.DEFAULT_GOAL := help
.PHONY: help run demo build test lint fmt check install uninstall clean

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z]+:.*## / { printf "  make %-9s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

run: ## Build and start the app
	$(CARGO) run --release

demo: ## Start the app with made-up drives, to try the buttons safely
	$(CARGO) build
	$(CARGO) run --example demo

build: ## Build the optimised app (target/release/disker)
	$(CARGO) build --release --locked

test: ## Run the tests
	$(CARGO) test --locked

lint: ## Check formatting and common mistakes
	$(CARGO) fmt --all --check
	$(CARGO) clippy --all-targets --locked -- -D warnings

fmt: ## Format the code
	$(CARGO) fmt --all

check: lint test ## What CI runs: do this before a push

install: ## Build Disker and add it to your applications menu
	$(not_root_home)
	$(build_unless_root)
	install -Dm755 $(BIN) "$(BINDIR)/disker"
	install -Dm644 assets/disker.svg "$(HICOLOR)/scalable/apps/disker.svg"
	install -Dm644 assets/disker.desktop "$(APPDIR)/disker.desktop"
	sed -i 's|^Exec=disker|Exec=$(PREFIX)/bin/disker|' "$(APPDIR)/disker.desktop"
	$(refresh)

uninstall: ## Remove the installed app
	$(not_root_home)
	rm -f "$(BINDIR)/disker" "$(APPDIR)/disker.desktop" "$(HICOLOR)/scalable/apps/disker.svg"
	$(refresh)

clean: ## Delete everything that was built
	$(CARGO) clean
