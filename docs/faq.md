# Perguntas frequentes

## A lista de portas está vazia

O programa só mostra seriais USB (`ttyUSB`, `ttyACM` e equivalentes com dispositivo USB em sysfs). Portas virtuais e `ttyS` ficam de fora.

Confirme o cabo, `ls /dev/ttyUSB* /dev/ttyACM*`, e se o utilizador está no grupo `dialout`. A lista é relida ao abrir a janela e outra vez ~500 ms depois. Também há atualização manual no painel da máquina.

## Conectou mas diz que não parece GRBL

A porta abre a 115200. Se o firmware estiver noutro baud, o banner não contém `Grbl` / `[VER:` e `probe_grbl` falha. O connect faz soft-reset; isso é esperado e não apaga a posição de trabalho do GRBL.

## A gravação parou a meio e a UI ficou em “em andamento”

Versões anteriores esperavam `ok` com timeout longo e um `ok` partido na serial (`\r` sem `\n`, ou bytes separados) deixava a thread presa. O streaming atual trata `\r` e `\n`, sonda com `?` se a máquina ficar Idle sem `ok`, e o botão Cancelar liberta a UI. Se ainda falhar, leia `/tmp/cncgrbl_last_job.log`: a última linha `>` sem `< ok` é o comando em que parou.

## `ALARM:1` ao ligar o laser (`M3`)

Hard limit. O status `?` com `Pn:XY` (ou X, Y, Z) significa que o switch daquele eixo está ativo **agora**. O programa recusa o job nesse caso.

Afaste a cabeça dos fins de curso. Se `Pn:` aparecer no meio da mesa, a cablagem ou a inversão `$5` estão erradas — não é um problema do G-code. `$X` destrava um alarme já limpo; `$H` faz homing se estiver configurado.

## `error:20` durante a hachura

“Unsupported command”. Neste projeto apareceu com hachura densa demais e com `S` no mesmo bloco que `G1`. O G-code atual usa só `M3 S…` e `G1 F800 X… Y…`, e o espaçamento da hachura é uma fração do viewBox. Se voltar a aparecer, o log inclui o comando rejeitado.

## O desenho no material ficou pela metade mas não houve erro

Causas já tratadas no código: `M4` (potência dinâmica em traços curtos) e streaming que avançava sem `ok`. O job usa `M3`. Se o material ainda sair fraco, suba o percentual na UI — a cor clara e o `fill-opacity` reduzem S de propósito. Há um mínimo de cerca de 12% do limite para fills que não são quase transparentes.

## A cabeça não volta à origem

O último bloco é `M5` e `G0 X0 Y0` em coordenadas de **trabalho** (`G90`), não um homing. O zero é o WPos atual. Se o work offset estiver deslocado, “0,0” não coincide com o canto físico da mesa. A torre na tela só vai a (0, 0) quando o job termina com sucesso.

## O título não mostra a versão que eu mudei

O texto é `CNC GRBL  v` + `CARGO_PKG_VERSION`. Mude `version` em `Cargo.toml` e recompile. A titlebar desenhada pela app e o título da janela do sistema usam a mesma string.

## O link falha com Bus error

Disco cheio no meio do link. Liberte espaço (`cargo clean` apaga `target/`, que neste projeto fica grande por causa do GPUI) e compile de novo. Confirme que `src/*.rs` não ficaram com 0 bytes.
