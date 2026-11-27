# Changelog

O número visível na janela é o campo `version` de `Cargo.toml`.

## 0.1.0

### Added

- Janela GPUI com área de trabalho em mm, zoom, réguas e SVG posicionável.
- Torre com jog por setas, teclado e hold; Home para 0,0.
- Ligação USB ao GRBL 1.1 (115200): lista de portas, posição de trabalho, `$30`/`$31`/`$32`.
- Gravação do SVG: traço e preenchimento em hachura, cor mapeada para potência `M3`, limite percentual na UI.
- Streaming linha a linha com `ok`, cancelamento, regresso `G0 X0 Y0` e logs em `/tmp/cncgrbl_last_job.*`.
- Recusa de job quando `Pn:` indica fim de curso X/Y/Z.

### Notas

Não há versões anteriores publicadas neste repositório. O histórico abaixo do 0.1.0 vive nos commits.
