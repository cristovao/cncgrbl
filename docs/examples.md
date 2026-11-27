# Exemplos

Trechos do comportamento real do programa. Não são uma API pública: as funções abaixo são as que a UI chama.

## Importar e gravar

1. Ctrl+O (ou Arquivo → Importar) escolhe um `.svg`.
2. O retângulo do desenho nasce com 10×10 mm na origem da área. Arrastar move; as alças redimensionam, sempre dentro dos limites da mesa.
3. Com a CNC conectada, “Iniciar gravação” lê o ficheiro de novo, chama `parse_svg_drawing` e `build_engrave_gcode_from_drawing`.

Se o XML não tiver traços utilizáveis, a UI cai em `build_engrave_gcode_bbox`: contorno do retângulo mais hachura de 0,4 mm, tudo à potência escolhida.

`assets/sample.svg` é o caso de teste: retângulo com traço, círculo com fill e um path triangular. O teste `parses_sample_with_circle_fill` exige hachura do fill verde.

## Cor para potência

```rust
// preto a 80% do limite pedido → ~80
color_to_power_pct_with_opacity((0, 0, 0), 1.0, 80.0);

// branco → ~0 (não grava; só G0)
color_to_power_pct_with_opacity((255, 255, 255), 1.0, 80.0);
```

O valor entra em `power_pct_to_s`. Com `$30=1000` e `$31=0`, 50% na UI vira `M3 S500`.

## Dois pontos do viewBox para mm

ViewBox `0 0 200 200`, desenho colocado em (10, 20) mm com 40×40 mm:

- canto do SVG (0, 0) → (10, 20)
- centro (100, 100) → (30, 40)

Isto é `svg_to_machine_mm`. O eixo Y do SVG cresce para baixo na folha e o mesmo sentido é usado em mm da máquina (não há inversão extra).

## Jog da torre

Seta direita com passo de 1 mm, CNC ligada, manda:

```
$J=G91 G21 X1.000 Y0.000 F1000
```

Home (`Home` no teclado) calcula o delta até (0, 0) e envia um único jog, se a diferença não for nula.

## Job mínimo gerado

Para um segmento escuro o bloco parece-se com:

```
G21
G90
G94
M5
G1 F800
G0 X10.000 Y20.000
M3 S500
G1 F800 X50.000 Y20.000
M5
G0 X0 Y0
```

Durante o envio a barra mostra `Gravando N/M linhas…`. Cancelar pede à thread para parar no próximo ciclo e faz soft-reset.

## Diagnóstico depois de uma gravação

- `/tmp/cncgrbl_last_job.gcode` — linhas que foram para a máquina
- `/tmp/cncgrbl_last_job.log` — `>`, `ok`, `error:` e o status `?` inicial

Uma linha útil de status:

```
<Idle|MPos:0.938,0.225,0.000|FS:0,0|WCO:0.000,0.000,0.000>
```

`Pn:XY` no mesmo relatório significa fins de curso X e Y ativos; a gravação é recusada antes do `M3`.
