# Comandos de build, execução e pacote AppImage.
# `make` ou `make help` lista os alvos.

CARGO ?= cargo
VERSION := $(shell awk -F'"' '/^version[[:space:]]*=/ { print $$2; exit }' Cargo.toml)
ARCH := $(shell uname -m)

.PHONY: help build release run test appimage clean

.DEFAULT_GOAL := help

help:
	@echo "CNC GRBL $(VERSION)"
	@echo
	@echo "  make build      compila em debug (target/debug/cncgrbl)"
	@echo "  make release    compila em release (target/release/cncgrbl)"
	@echo "  make run        compila em debug e abre a janela"
	@echo "  make test       corre os testes (não precisa da CNC)"
	@echo "  make appimage   release + dist/cncgrbl-$(VERSION)-$(ARCH).AppImage"
	@echo "  make clean      apaga target/ e dist/"

build:
	$(CARGO) build

release:
	$(CARGO) build --release

run:
	$(CARGO) run

test:
	$(CARGO) test

appimage: release
	bash packaging/appimage.sh target/release/cncgrbl dist

clean:
	$(CARGO) clean
	rm -rf dist
