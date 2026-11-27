# Notas para alterações assistidas

Contexto estável para quem (pessoa ou agente) for editar este repositório. O sistema está descrito em [ARCHITECTURE.md](ARCHITECTURE.md).

## Não assumir

- Não há `api.md`. A “API” é a serial GRBL e as funções em `grbl.rs` / `svg_engrave.rs`.
- `serialport` não deve voltar a ligar `libudev` sem um motivo explícito.

## Ao mudar a gravação

- Potência com `M3 S` numa linha própria. Não reintroduzir `M4` nem `S` no `G1`.
- Cada `G1` de corte leva `F800` (constante `ENGRAVE_FEED_MM_MIN`).
- O job acaba com `M5` e `G0 X0 Y0`.
- Streaming: uma linha, esperar `ok`, aceitar fim de linha `\r` ou `\n`. Não voltar a um timeout curto que ignora `ok` atrasado nem a character-counting sem testar na máquina.
- Se `Pn:` tiver X, Y ou Z, não enviar o job.
- Soft-reset (`0x18`) só em falha. No connect ele é intencional para obter o banner.

## Ao mudar o SVG

- Hachura escala com o viewBox (`FILL_HATCH_VIEW_FRACTION`). Não fixar um passo de 1 unidade SVG: em viewBox grande vira micromovimento em mm.
- Coordenadas do SVG mapeiam para mm com `svg_to_machine_mm`. Y não é invertido.
- Teste de referência: `assets/sample.svg`.

## Ficheiros de diagnóstico

`/tmp/cncgrbl_last_job.log` e `/tmp/cncgrbl_last_job.gcode` são a primeira leitura quando a gravação física não bate com a UI.

## UI

GPUI 0.2. Título: `APP_NAME` e `env!("CARGO_PKG_VERSION")`. Portas: `refresh_ports` na abertura da janela e ~500 ms depois. `engraving` só fica false em `JobFinished` ou se a conexão cair — não libertar o botão com um timer fixo.
