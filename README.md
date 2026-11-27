# CNC GRBL

Aplicação de mesa para posicionar um SVG numa área de trabalho em milímetros e gravá-lo a laser numa CNC com firmware [GRBL](https://github.com/gnea/grbl) 1.1.

Interface em [GPUI](https://github.com/zed-industries/zed) (Rust). A comunicação serial (115200 baud) envia jog, consulta `$30`/`$32` e faz streaming de G-code linha a linha.

```bash
make run        # compila e abre
make appimage   # dist/cncgrbl-<versão>-<arch>.AppImage
```

Documentação: [docs/index.md](docs/index.md). Comandos: [docs/installation.md](docs/installation.md).
