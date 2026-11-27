# Contribuir

Projeto pequeno, um binário Rust. Não há Git Flow obrigatório nem serviços externos.

## Ambiente

Siga [installation.md](installation.md): Rust recente, bibliotecas do GPUI e, para experimentar na máquina, permissão na porta serial.

```bash
cargo test
cargo run
```

Os testes não abrem a serial. Qualquer mudança em parse de status, G-code ou SVG deve ganhar ou ajustar um teste em `grbl::tests` ou `svg_engrave::tests`.

## Onde mexer

Leia [ARCHITECTURE.md](ARCHITECTURE.md) antes de alterar o streaming ou o formato do G-code. Essas duas partes já partiram jobs reais (`error:20`, `ALARM:1`, `ok` perdido).

- UI e estado da janela: `src/main.rs`
- Serial, jog, G-code, streaming: `src/grbl.rs`
- Interpretação do SVG: `src/svg_engrave.rs`

Mantenha a escrita serial dentro da thread do worker. A UI manda `WorkerCmd` e lê `WorkerEvent`.

## Commits

Mensagens curtas no imperativo, com o motivo:

```
fix: espera ok partido por CR antes de avançar o job

O firmware devolve "ok\r" e o parser só cortava em LF, deixando a UI presa.
```

Prefixos úteis: `feat`, `fix`, `docs`, `refactor`, `test`.

## Versão

A janela mostra `Cargo.toml` `version`. Ao fechar uma alteração visível para quem opera a CNC, suba o patch e registe em [CHANGELOG.md](CHANGELOG.md).
