# FrogN64 Rust 0.3.0 para PSP

O emulador já processa gráficos 3D e listas de áudio em Rust por meio do RSP em HLE. O desempenho e a compatibilidade ainda são experimentais. Não há saída de som no PSP nem suporte a saves. Veja as [medições de GoldenEye 007](../docs/GOLDENEYE-RUST.md).

O ZIP traz dois cartuchos originais para testes. **Frog Pond** desenha um lago, lê o controle do N64 e move um sapo. **Hardware.z64** testa a inicialização, a memória e o envio de tarefas ao RSP. Nenhum jogo comercial acompanha a distribuição.

| Menu do FrogN64 | Resultado esperado ao apertar R |
| --- | --- |
| ![Menu em Rust](../docs/images/rust/menu.png) | ![Duas linhas PASS e arquivo salvo](../docs/images/rust/report.png) |
| ![Frog Pond em 4:3](../docs/images/rust/pond.png) | ![Sapo após mover à direita](../docs/images/rust/moved.png) |
| ![Menu de pausa](../docs/images/rust/pause.png) | ![Opções de vídeo, memória e inicialização](../docs/images/rust/settings.png) |

As capturas desta página vêm da VRAM do PPSSPPHeadless 1.20.4. A [referência do visual antigo](../docs/images/frogn64-menu.png) veio de um PSP físico. O novo menu e o emulador foram escritos em Rust. As duas imagens do XMB vieram do projeto anterior. Nenhum objeto do núcleo C++ entra na build.

## Primeiro teste no aparelho

1. Descompacte `dist/FrogN64Rust-PSP.zip`. Em um PSP com suporte a homebrew, copie a pasta inteira `FrogN64Rust` para `PSP/GAME/` no cartão. Preserve uma cópia de testes anteriores se essa pasta já existir. A instalação antiga `FrogN64` fica separada.
2. Confira `PSP/GAME/FrogN64Rust/EBOOT.PBP`, ejete o cartão ou encerre o modo USB e abra **FrogN64 Rust** no menu Jogo do PSP.
3. No menu verde, aperte **R** uma vez e aguarde o resultado. Espere **PASS** nas linhas de 4 e 8 MiB e a confirmação de gravação. Fotografe a tela se o arquivo não puder ser gravado. **O** volta ao menu.
4. Em **Load game**, abra **Frog Pond.z64** com **X**. Mova o sapo até as bordas com o direcional. **SELECT** pausa, **O** retoma, **Restart game** o traz ao centro e **Return to main menu** volta ao início. Confira em **Recent games** se só há uma entrada do jogo.
5. Em **Emulator settings**, alterne entre 4:3 e Stretch e entre 4 e 8 MiB. Mantenha **Direct** para Frog Pond. A configuração vale até sair do aplicativo. O atalho **Frog Pond demo** sempre usa Direct.
6. Saia por **Exit to XMB**. Copie `frog-test.txt` e, em caso de erro de execução, `frog-error.txt` da pasta do EBOOT. Anote o modelo, o firmware e qualquer defeito de imagem ou de controle. O próximo autoteste substitui o relatório.

O ZIP inclui o [roteiro de teste](LEIA-ME.txt). Para uma sessão por cabo com coleta automática, veja [PSPLink](../docs/PSPLINK.md#frogn64-rust).

## Conferir o relatório no Mac

Com o ZIP usado na instalação ainda em `dist/`, execute a partir da raiz do projeto, substituindo o caminho pelo do arquivo copiado.

```sh
python3 -B Tools/psp_run.py verify-report caminho/para/frog-test.txt
```

O verificador confere a versão e o identificador das fontes com `BUILD-INFO.txt`, as duas configurações de RAM, os quatro quadros de referência, a contagem de instruções e os tempos. Na versão 0.3, exige também `rsp_mix=PASS`, `rsp_display_list=PASS` e `sp_dp_irq=PASS` em cada fase. `RUNNING` indica um teste ainda em andamento ou interrompido. Em caso de `FAIL`, procure `error=` na seção correspondente. Se a mensagem for `Hardware.z64  Io`, confira se a subpasta `Tests` foi copiada junto com o EBOOT.

O teste usa o clock atual e registra a frequência, o firmware, a memória livre e o maior bloco disponível antes, durante e após cada fase. Os campos `cpu_us`, `video_us` e `wait_us` são totais em microssegundos para 32 atualizações. A tela mostra a média por atualização. O tempo de espera pela troca de página e a verificação dos pixels ficam fora das médias de CPU e vídeo. Cada atualização processa 16.384 instruções. Essa medida não equivale aos FPS de um jogo.

| Programa | O que precisa acontecer em 4 e 8 MiB |
| --- | --- |
| [Hardware.z64](diagnostic/hardware.S) | Partir de `A4000040`, transferir o programa por PI, calcular 3,0 e 9,0 em precisões diferentes, transferir o resultado pela DMEM do SP, acessar a última palavra de RAM e reler o resultado por uma página da TLB. |
| Tarefas de Hardware.z64 | Aplicar ganho de ½ a 16 amostras com sinal, desenhar um retângulo vermelho de 4 × 3 pixels e conferir as interrupções independentes de SP e DP. |
| [Frog Pond](core/examples/pond.rs) | Executar 524.288 instruções com entrada controlada. As assinaturas do quadro de 320 × 240 são `7d0bfd14` nas etapas 0, 12 e 31 e `5ad94ec8` na etapa 6. |

As [verificações](diagnostic/checks.rs) são compartilhadas pelo Mac e pelo PSP. O teste manual complementa a entrada simulada, pois exercita o direcional físico e o menu de pausa.

## Compilar e repetir os testes

A compilação é local no macOS, sem Docker. O limite do projeto é de 10 GB, contando histórico, dependências, temporários e artefatos. O script verifica o uso de disco antes e depois da build, reserva margem de 500 MB na partida, usa `dist/tmp` e mantém o Cargo offline. Use apenas ferramentas locais. Qualquer download futuro deve ficar nesta pasta de projeto.

A build usa Rust estável com Clippy e rustfmt, `nightly-2026-04-13` com rust-src, `cargo-psp`, rust-psp na revisão `e4cc06f6fa50fa45dc3ae8b332e8a2b67625f588` já em cache, `mips-linux-gnu-as`, `mips-linux-gnu-objcopy`, `zip`, `unzip` e `shasum`. O montador só gera o cartucho do diagnóstico. O núcleo não depende do SDK do PSP.

```sh
./scripts/psp-rust.sh
python3 -B tests/headless/test_psp_run.py -q
python3 -B tests/headless/test_benchmark_rust_psp.py -q
```

O script verifica formatação e Clippy, roda os testes em debug e release, gera e executa os cartuchos no Mac antes de empacotar o aplicativo. A pasta pronta fica em `dist/rust/PSP/GAME/FrogN64Rust/`. O ZIP contém nove arquivos. `Revision` identifica o commit de base. `Source-SHA256` identifica as entradas da build local, inclusive alterações ainda sem commit. Há hashes separados para EBOOT e cartuchos.

Para testar o ZIP e o PRX após compilar, use o PPSSPPHeadless local com suporte a `PPSSPP_PSP_MODEL`. O comando abaixo usa o binário já disponível neste Mac. Cada execução salva relatórios, logs e cópias isoladas em `dist/qa-rust-*/`. Não acessa o aparelho nem o servidor USB.

```sh
python3 -B Tools/qa_rust_psp.py ../pessoal-nfsu2-psp/.tools/ppsspp-1.20.4/build/PPSSPPHeadless
```

Para inspecionar apenas o núcleo no Mac, use o exemplo `inspect` com um cartucho local. O primeiro comando deve terminar em `80000550`, com uma tarefa de cada tipo e vídeo desativado. O segundo deve apresentar `VI 320x240`.

```sh
game=dist/rust/PSP/GAME/FrogN64Rust
cargo run --offline --locked --release --manifest-path rust/core/Cargo.toml --example inspect -- --ipl3 "$game/Tests/Hardware.z64" 256
cargo run --offline --locked --release --manifest-path rust/core/Cargo.toml --example inspect -- --direct "$game/Roms/Frog Pond.z64" 524288
```

## Evidências da build local 5f2135d8

- Os 120 testes Rust passaram em debug e release no Mac. No PPSSPP, os perfis PSP-1000 e Slim passaram nas duas configurações de RAM. O total de memória livre e o maior bloco voltaram aos valores iniciais após cada teste.
- Em 4:3, o quadro do Frog Pond após a pausa e a retomada foi idêntico ao anterior. O reinício restaurou o primeiro quadro pixel a pixel.
- Na interface do PSP-1000 emulado, o modo Cartridge IPL3 exibiu os créditos iniciais e o logo 3D de GoldenEye. O usuário consegue interromper a execução com SELECT e retornar com círculo.
- Ainda não há medições desta versão em um PSP físico. Os tempos mostrados nas capturas são do emulador.

## Cobertura e próximos passos

| Parte | Implementação atual e limites |
| --- | --- |
| [Cartucho](core/src/cart.rs) e [boot](core/src/boot.rs) | Reconhece z64, v64 e n64. Direct carrega até 1 MiB a partir de 0x1000. Cartridge IPL3 inicia o código do cartucho após simular a entrega de controle por IPL2. O PIF completo e a compatibilidade com outros programas ainda precisam de validação. |
| [CPU](core/src/cpu.rs) e [COP1](core/src/fpu.rs) | Interpretador VR4300 com delay slots, CP0 parcial, interrupções e ponto flutuante simples e duplo por software. A temporização é aproximada. Falta validar mais casos de exceções, NaN e subnormais. |
| [TLB](core/src/tlb.rs) | 32 pares de páginas, ASID e tamanhos de 4 KiB a 16 MiB em endereços virtuais de 32 bits. A CPU entrega faltas de tradução aos vetores emulados e preserva o diagnóstico quando o espaço reservado ao vetor na RAM está zerado. |
| [Barramento](core/src/bus.rs), [SP](core/src/sp.rs), [SI](core/src/si.rs) e [AI](core/src/ai.rs) | Transferências síncronas de SP e SI, acesso à RAM do PIF, controle Joybus e temporização dos dois buffers da AI. O agrupamento de laços de espera respeita a próxima transferência de áudio, a linha de vídeo e o temporizador da CPU. |
| [RSP em HLE](core/src/rsp.rs) | Lê o descritor OSTask na DMEM em 0xFC0 quando o software libera o SP. Processa as listas de forma síncrona, sinaliza a conclusão e trata o congelamento do DP. Um microcódigo ou comando sem suporte pode interromper a execução. Não há interpretador de microcódigo arbitrário. |
| [Áudio](core/src/rsp_audio.rs) e [DSP](core/src/rsp_dsp.rs) | ABI1 e variante de GoldenEye. Decodificação ADPCM, reamostragem, controle de volume, mistura e PCM estéreo em RDRAM. A AI emula a duração das transferências. Falta entregar as amostras ao PSP. |
| [Gráficos](core/src/rsp_gfx.rs) e [RDP](core/src/rdp.rs) | Subconjuntos de Fast3D, F3DEX, F3DEX2 e GoldenEye, com matrizes, iluminação, recorte e TriX. A rasterização em software cobre retângulos, triângulos, [pacotes de arestas](core/src/rdp_edge.rs) e [texturas](core/src/rdp_texture.rs). A cobertura, a combinação de cores e a profundidade são aproximadas. |
| [Vídeo](core/src/video.rs) e [aplicativo](psp/src/main.rs) | Framebuffer linear RGBA5551 ou RGBA8888. Duas páginas de VRAM, fontes do firmware e cache de leitura de 4 KiB. Sem filtros do VI ou entrelaçamento. |

O próximo passo de desempenho é medir separadamente a CPU, o áudio e o custo da rasterização na missão Dam, antes de escolher o que acelerar no Allegrex e na GPU do PSP.

O formato das tarefas segue a documentação de [OSTask](https://ultra64.ca/files/documentation/online-manuals/functions_reference_manual_2.0i/os/OSTask.html). As referências de comandos são os cabeçalhos [GBI](https://ultra64.ca/files/documentation/online-manuals/man/header/gbi.htm) e [RCP](https://ultra64.ca/files/documentation/online-manuals/man/header/rcp.htm), o [resumo do RDP da SGI](https://ultra64.ca/files/documentation/silicon-graphics/SGI_RDP_Command_Summary.pdf#page=13) e o [RSP HLE do Mupen64Plus](https://sources.debian.org/src/mupen64plus-rsp-hle/2.6.0-2/src/) para a ABI de áudio.

Referências técnicas disponíveis no [manual do VR4300](https://n64dev.org/p/U10504EJ7V0UMJ1.pdf) e na [documentação do N64](https://n64.readthedocs.io/). Consulte os [créditos do FrogN64 Rust](licenses/FrogN64Rust.txt) e as [licenças das dependências](licenses/Rust-deps.txt).
