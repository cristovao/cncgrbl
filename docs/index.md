# CNC GRBL

Editor de mesa que coloca um desenho SVG numa área de trabalho em milímetros e grava esse desenho a laser numa CNC com firmware GRBL 1.1.

Não há servidor, banco de dados nem API HTTP. Tudo corre num processo: a janela (GPUI) e uma thread serial dedicada.

## Sumário

- [O que o programa faz](#o-que-o-programa-faz)
- [Fluxo de uso](#fluxo-de-uso)
- [Instalação](installation.md)
- [Arquitetura e código](ARCHITECTURE.md)
- [Exemplos](examples.md)
- [FAQ](faq.md)
- [Contribuir](CONTRIBUTE.md)
- [Notas para quem altera o código](ai_notes.md)
- [Changelog](CHANGELOG.md)

## O que o programa faz

- Mostra a área de trabalho (padrão 300×300 mm, ajustável) sem esticar o retângulo ao redimensionar a janela.
- Importa um SVG, posiciona e redimensiona em mm, com zoom e scroll.
- Move um alvo (“torre”) com setas, teclado ou hold, e envia o mesmo deslocamento como jog `$J` quando a CNC está ligada.
- Lista portas USB ao abrir, conecta a 115200 baud, lê a posição de trabalho e os parâmetros do laser (`$30`, `$31`, `$32`).
- Gera G-code a partir dos traços e do preenchimento do SVG. A cor vira potência, limitada pelo percentual escolhido na interface.
- Envia o job linha a linha, espera cada `ok`, volta a `G0 X0 Y0` no fim e mostra o progresso na barra de estado.

## Fluxo de uso

1. Abrir o programa. A lista de portas USB é atualizada na abertura e de novo cerca de 500 ms depois.
2. Importar um SVG (menu Arquivo ou Ctrl+O) e colocá-lo na área.
3. Ajustar limites da mesa, tamanho do desenho e posição da torre se precisar alinhar o zero da máquina.
4. Ligar a CNC, escolher a porta e conectar. A barra de estado mostra posição e resumo do laser (`S atual/máximo`).
5. Escolher a potência máxima (0–100% de `$30`) e iniciar a gravação.
6. No fim, o laser desliga (`M5`) e a cabeça vai para X0 Y0. A torre na tela acompanha esse retorno quando o job termina sem erro.

Se os fins de curso estiverem ativos (`Pn:` com X, Y ou Z), a gravação não começa. Ver [FAQ](faq.md).
