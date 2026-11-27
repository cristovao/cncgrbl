# Arquitetura e código

Binário único `cncgrbl`. Três módulos em `src/`:

| Módulo | Papel |
| --- | --- |
| `main.rs` | Estado da janela (`Workspace`), layout GPUI, interação do grid e orquestração do job |
| `grbl.rs` | Portas USB, conexão serial, jog, G-code e streaming |
| `svg_engrave.rs` | Leitura do SVG, traços, hachura de preenchimento e conversão para mm |

Dependências em `Cargo.toml`: `gpui` 0.2 (UI), `serialport` 4 sem `libudev` (a listagem usa `/sys`), `roxmltree` (XML do SVG). `libc` está fixo em 0.2.189 por causa de uma dependência transitiva do GPUI.

## Estado da interface

`Workspace` em `src/main.rs` guarda tudo o que a janela precisa:

- SVG: caminho, origem e tamanho em mm, arrasto de mover ou redimensionar.
- Vista: tamanho do viewport, zoom (0,25–4), limites da mesa (padrão 300 mm, entre 1 e 1000).
- Torre: posição em mm e uma geração de “hold” para cancelar a repetição das setas.
- Máquina: lista de portas, porta selecionada, `Option<GrblConnection>`, texto de estado, `LaserInfo`, percentual de potência e a flag `engraving`.

A escala do grid é `fit_px_per_mm`: o retângulo dos limites cabe no viewport (como `object-fit: contain`) e o zoom multiplica essa escala. Por isso maximizar a janela não deforma o desenho.

A UI é uma árvore de `div` do GPUI mais `canvas` para a grelha, réguas, seleção do SVG e o alvo da torre. O painel de propriedades (largura fixa) tem área de trabalho, máquina, potência/gravação e torre. A barra de estado no fundo repete `machine_status`.

Ações de teclado (`actions!`): importar SVG, zoom, setas da torre e Home (volta a torre a 0,0 e, se conectada, envia o jog correspondente).

## Conexão com a CNC

`GrblConnection::connect` abre a porta a **115200** 8N1, envia soft-reset (`0x18`), espera o banner e confirma que é GRBL (`probe_grbl`). Em seguida `query_machine_snapshot` manda `?` e `$$` e preenche:

- posição de trabalho (`WPos`, ou `MPos` menos `WCO`);
- spindle atual no campo `FS:feed,spindle`;
- `$30` máximo de S, `$31` mínimo, `$32` modo laser.

A porta fica na thread do worker. A UI só fala por `mpsc`:

- comandos `Jog`, `Job`, `Disconnect` (UI → thread);
- eventos `JobProgress` e `JobFinished` (thread → UI), lidos com `poll_events` a cada 200 ms enquanto `engraving` está ativo.

`list_ports` fica só com seriais USB (em Linux, `ttyUSB`/`ttyACM` confirmados em sysfs ou `/dev/serial/by-id`). Ao abrir a janela, `refresh_ports` corre de imediato e outra vez após 500 ms.

Jog: `$J=G91 G21 X… Y… F1000`. A UI move a torre em mm e manda só o delta que coube dentro dos limites.

## Do SVG ao G-code

`parse_svg_drawing` (`svg_engrave.rs`) lê o `viewBox` (ou `width`/`height`) e percorre elementos `path`, `line`, `polyline`, `polygon`, `rect`, `circle` e `ellipse`.

- Contorno: cor de `stroke` (atributo ou `style`), opacidade de traço.
- Preenchimento: cor de `fill` virada em hachuras horizontais. O espaçamento é 2% do lado menor do viewBox, limitado entre 0,8 e 12 unidades do SVG. Um valor fixo pequeno gerava centenas de micro-movimentos e o GRBL respondia `error:20`.
- `path` cobre `M/L/H/V/C/Q/Z` (e minúsculas, relativas). Curvas são amostradas em segmentos.

`color_to_power_pct_with_opacity` usa luminância (preto = mais potência, branco ≈ 0) vezes a opacidade, limitada pelo percentual da UI. Traços com alguma opacidade recebem pelo menos 12% desse limite, para fills claros ainda marcarem.

`svg_to_machine_mm` normaliza o ponto no viewBox e coloca-o no retângulo `svg_origin_mm` + `svg_size_mm`.

`build_engrave_gcode_from_drawing` (`grbl.rs`) produz:

```
G21
G90
G94
M5
G1 F800
G0 X… Y…          ; viagem, laser desligado em modo $32=1
M3 S…             ; potência constante; S só aqui, não no G1
G1 F800 X… Y…
…
M5
G0 X0 Y0
```

`M3` em vez de `M4`: no modo laser dinâmico (`M4`) segmentos curtos de hachura quase não sobem o PWM e o material fica pela metade. `F800` vai em cada `G1` porque, depois de um alarme, o feed modal pode ter-se perdido. Se o SVG não parsear, `build_engrave_gcode_bbox` grava o retângulo e uma hachura de 0,4 mm.

`power_pct_to_s` mapeia 0–100% no intervalo `$31`…`$30` (fallback 0…1000).

O texto do job é gravado em `/tmp/cncgrbl_last_job.gcode`.

## Streaming

`stream_gcode_job` envia **uma linha de cada vez**, terminada em `\r\n`, e só avança depois de um `ok`.

`LineBuf` junta bytes até `\r` ou `\n`. Respostas partidas (`o` + `k`) e firmwares que usam só `\r` continuam a ser reconhecidos.

Se passar ~1,5 s sem `ok`, a thread manda `?`. Se o estado for `Idle`, reenvia a linha até duas vezes e depois falha com stall. O timeout por linha é 45 s. Cancelar (botão na UI) levanta um `AtomicBool` lido nesse ciclo.

Antes do job, `ensure_unlocked`:

- lê `?`;
- se `Pn:` tiver X, Y ou Z, **recusa** gravar (`ALARM:1` / hard limit; `P` de probe não conta);
- se já estiver em `<Alarm>`, manda `$X` e volta a verificar os pinos.

No fim do envio, `wait_until_idle` espera `<Idle>`: `ok` só significa que o planner aceitou a linha, não que o movimento acabou. Sucesso devolve a torre da UI para (0, 0). Falha faz soft-reset (`0x18`) para esvaziar o buffer e apagar o laser, e a barra de estado mostra o erro.

O log linha a linha fica em `/tmp/cncgrbl_last_job.log`.

## Onde alterar o quê

| Pedido | Sítio |
| --- | --- |
| Layout, painéis, atalhos, zoom, torre na tela | `src/main.rs` |
| Porta, baud, jog, streaming, formato do G-code | `src/grbl.rs` |
| Que elementos SVG entram, hachura, cor → % | `src/svg_engrave.rs` |
| Versão no título | `Cargo.toml` (`CARGO_PKG_VERSION`) e `APP_NAME` em `main.rs` |

Testes unitários estão nos próprios módulos (`cargo test`): parse de status GRBL, `LineBuf`, luminância e o SVG de `assets/sample.svg`.

## Invariantes

- Coordenadas de trabalho são milímetros, absolutas (`G21` `G90`).
- A UI não escreve na serial fora da thread do worker.
- Não usar `M4` para este job de hachura.
- Não colocar `S` no mesmo bloco que `G1` neste firmware (houve `error:20`).
- Não iniciar job com fim de curso ativo em `Pn:`.
- Soft-reset no meio de um job bem-sucedido apaga o que ainda está no planner; só usar em erro.
