# Instalação

Aplicação de mesa em Rust. Não usa banco de dados nem servidor de aplicação.

## Pré-requisitos

- Rust estável com Cargo (edition 2024 no `Cargo.toml`; use uma toolchain recente).
- Linux com as bibliotecas nativas do GPUI: FreeType, X11/XCB, xkbcommon. Em Wayland o GPUI também liga a protocolos Wayland já puxados pelo crate.
- Acesso à porta serial da CNC (grupo `dialout` no Ubuntu/Debian).

```bash
rustc --version
sudo usermod -aG dialout "$USER"
# terminar a sessão e entrar de novo para o grupo valer
```

Pacotes típicos no Ubuntu/Debian:

```bash
sudo apt install build-essential pkg-config libfreetype6-dev libxcb1-dev libxkbcommon-dev
```

`serialport` está com `default-features = false` de propósito: não exige `libudev`. A lista de portas lê `/sys` e `/dev/serial/by-id`.

## Compilar e correr

Na raiz do repositório, o `Makefile` cobre o dia a dia:

```bash
make build      # target/debug/cncgrbl
make run        # compila em debug e abre a janela
make release    # target/release/cncgrbl
make test       # não precisa da CNC
make appimage   # dist/cncgrbl-<versão>-<arch>.AppImage
make clean
```

`make` sem alvo mostra esta lista. Por baixo é `cargo`; `cargo run` e `cargo test` continuam válidos.

### AppImage

`make appimage` compila em release, junta as bibliotecas que o binário liga (XCB, xkbcommon e dependências, mais os dados de teclado em `/usr/share/X11/xkb`) e gera o pacote em `dist/`. O `appimagetool` é descarregado para `target/` na primeira vez (`curl`).

Glibc, o carregador e `libvulkan.so.1` ficam no sistema de quem corre o pacote: o Vulkan tem de ser o do GPU dessa máquina. O AppImage pede uma glibc pelo menos tão recente como a da máquina onde foi gerado. Quem for distribuir para distros antigas deve gerar o pacote numa base mais antiga.

Precisa de espaço em disco: o perfil release do GPUI é grande, e `/tmp` recebe a pasta temporária do pacote.

A versão mostrada no título da janela é a de `Cargo.toml` (`0.1.0` neste momento).

## Ligação serial

A CNC tem de falar GRBL 1.1 a **115200** baud, 8 bits, sem paridade, 1 stop bit. Ao conectar, o programa faz soft-reset e espera o banner `Grbl`.

Se a lista de portas vier vazia: cabo USB, permissão em `/dev/ttyUSB*` ou `/dev/ttyACM*`, e o refresh automático da abertura (repetido após 500 ms). O botão de atualizar no painel da máquina chama o mesmo `refresh_ports`.

## Notas de build nesta máquina

`.cargo/config.toml` pode apontar `rustflags` para um diretório `.libs` local (bibliotecas nativas extras). Esse caminho é da máquina de desenvolvimento; noutro computador, ajuste ou remova a linha se o linker não precisar dela.

O GPUI gera um binário grande em debug. Se o disco encher durante o link, o `ld` pode morrer com *Bus error* e um ficheiro fonte pode ficar truncado. Vale a pena `cargo clean` e confirmar espaço livre em `/home` antes de insistir no build.
