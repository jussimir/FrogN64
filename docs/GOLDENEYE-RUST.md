# GoldenEye 007 no FrogN64 Rust

**O FrogN64 Rust 0.3.0 chegou à missão Dam no PPSSPP em 12/12/2026.** A execução passou pelos créditos, logos e menus e produziu uma imagem em primeira pessoa. A meta de 30 FPS no PSP físico continua em aberto. Ainda não há medição de FPS de gameplay. Os [resultados do núcleo C++](GOLDENEYE.md) pertencem à versão anterior.

## Repetir o teste no PPSSPP

Execute na raiz do projeto no Mac. O arquivo local de GoldenEye 007 (USA) tem 12 MiB. A comparação usa a mesma ROM e o mesmo EBOOT, primeiro com agrupamento dos laços ociosos, depois com cada instrução interpretada separadamente.

```sh
./scripts/psp-rust.sh
python3 -B Tools/benchmark_rust_psp.py dist/roms/GoldenEye-USA.z64 --model 1000 --compare
python3 -B Tools/benchmark_rust_psp.py dist/roms/GoldenEye-USA.z64 --model slim --compare
python3 -B Tools/benchmark_rust_psp.py dist/roms/GoldenEye-USA.z64 --model slim --instructions 565000000
python3 -B Tools/benchmark_rust_psp.py dist/roms/GoldenEye-USA.z64 --model slim --dam --instructions 1200000000
python3 -B Tools/benchmark_rust_psp.py dist/roms/GoldenEye-USA.z64 --model 1000 --dam
```

O [controlador](../Tools/benchmark_rust_psp.py) usa o PPSSPPHeadless 1.20.4 disponível neste Mac com suporte a `PPSSPP_PSP_MODEL`. A opção `--headless` aceita outro binário local. O padrão usa IPL3, 4 MiB de RDRAM e 120 milhões de instruções concluídas. Para verificar outros caminhos, use `--mode direct` ou `--ram 8`. A ROM e as pastas de execução ficam em `dist/`, ignorado pelo Git. A lista de arquivos do ZIP de distribuição exclui a ROM e a configuração de teste.

Com `--dam`, o [roteiro de controle](../rust/diagnostic/dam.rs) envia START durante oito campos a cada 55 campos do VI, começando no campo 70 e liberando o controle após o campo 1.250. O EBOOT amostra o controle em blocos de 100 mil passos. O limite padrão desse roteiro é de 1,96 bilhão de instruções concluídas. A sequência foi testada com a ROM americana, IPL3 e 4 MiB. Ela selecionou 00 Agent nesta build. Nenhum dado da missão é injetado na RAM.

Cada execução salva `result.json`, `ppsspp.log` e `game/frog-bench.txt` em uma pasta própria dentro de `dist/benchmarks/`. Com `--compare`, o arquivo `comparison.json` reúne os dois relatórios após conferir a identidade dos binários, o PC, o código de parada, a assinatura da RAM, o estado de vídeo e os contadores. O valor `STOP` indica uma parada da CPU emulada. `LIMIT` indica apenas que o orçamento terminou. Uma comparação bem-sucedida pode reproduzir a mesma falha nos dois modos.

Quando o VI fornece uma imagem, o EBOOT grava `game/frog-frame.rgba` após a medição. O controlador confere a assinatura FNV-1a de todos os bytes RGBA antes de gerar `frame.png`. A captura representa a saída do núcleo antes da escala para a tela do PSP. Na interface normal do EBOOT também foram conferidos na VRAM os créditos iniciais, a pausa, a retomada e o logotipo 3D.

## Resultado com o RSP em HLE

Cada linha corresponde a uma execução desde o boot. O tempo é cumulativo no relógio do PSP emulado a 222 MHz. O teste inclui a interpretação da CPU, as tarefas de áudio e a rasterização em software. Não inclui os menus do PSP, cópia para a tela, espera por vblank, gravação da captura ou conferência final da RAM.

| Ponto observado | Perfil | Instruções | Tarefas de áudio | Tarefas gráficas | Triângulos | Tempo virtual | FNV da imagem |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| Créditos | 1000 e Slim | 120.000.000 | 16 | 18 | 168 | 57,59 s | `1a1641b2` |
| Logo 3D | Slim | 565.000.000 | 158 | 302 | 24.538 | 166,39 s | `1b4fd17e` |
| Objetivos de Dam | Slim | 1.200.000.000 | 360 | 639 | 81.021 | 722,27 s | `3181964d` |
| Dam em primeira pessoa | 1000 | 1.960.000.000 | 603 | 943 | 585.064 | 2.543,65 s | `2f8507cf` |

Na primeira linha, os dois modelos também executaram cada instrução separadamente. As quatro execuções terminaram no PC `70000720`, com RDRAM `f087e04f`, imagens idênticas e os mesmos contadores de áudio, vídeo e gráficos. O modo escalar levou 161,44 s. O agrupamento de 84.858.662 instruções ociosas reduziu o tempo em um fator de 2,80. Na build intermediária, o agrupamento ficava desativado enquanto havia áudio em transferência e o mesmo trecho levava 95,21 s.

O teste de Dam no PPSSPP levou 112,44 s de tempo real no Mac. A contagem de 1.242 campos do VI inclui a inicialização, os menus e buffers repetidos. O núcleo terminou no PC `7F0B1B60`, com 511.814 comandos de áudio, 943 sincronizações do DP e imagem de 320 × 237. O exemplo nativo abaixo atingiu o mesmo PC, os mesmos contadores e a mesma assinatura de imagem.

```sh
cargo run --offline --locked --release --manifest-path rust/core/Cargo.toml --example inspect -- --dam dist/roms/GoldenEye-USA.z64
```

O RSP executa listas de som e gera PCM na RDRAM. O PSP ainda não reproduz esse áudio. Para desenhar o céu de Dam, o jogo envia um pacote de triângulo sombreado e texturizado em 40 comandos, cada um com 32 bits de dados. O núcleo reconstrói o pacote e rasteriza as arestas com gradientes de cor e textura. A iluminação, a profundidade e a mistura de cores ainda podem divergir do console.

| Identificação da versão 0.3.0 | SHA-256 |
| --- | --- |
| Fontes da build local | `5f2135d8cdfccae5e49c3223123d70435fdb5ea7b7b689a8546412bcf271743c` |
| EBOOT | `65375527980143a48112c8a55520528288684474ceeb6c0a452514e674e76576` |
| ZIP | `50ea28c379453a24070d1126f17d22317c1d04e83e0beb1f8b0747075559c797` |

## Medição anterior ao RSP em HLE em 11/12/2026

O ponto de partida foi o commit `5dad6a55`. No menu em Rust, abrir a ROM em Direct reproduziu `Unmapped(BFC007FC)` no PC `70017B74`. O núcleo local passou a tratar as leituras do PIF, a consulta de presença do 64DD, as exceções da TLB e a programação da interface de áudio. O VI deixou de exibir dados de RAM quando a janela horizontal está fechada.

| Execução com IPL3 e 4 MiB | Tempo de CPU emulada até a parada | Instruções agrupadas |
| --- | ---: | ---: |
| Instrução por instrução | 85,701 s | 0 |
| Laços de espera agrupados | 19,802 s | 54.447.906 |

Os perfis PSP-1000 e Slim a 222 MHz produziram esses mesmos tempos no relógio virtual. A medição cobre o trecho entre o início da interpretação de IPL3 e a primeira tarefa do RSP. Não inclui a leitura inicial do cabeçalho, a conferência final da RAM, a interface do PSP ou a apresentação de quadros. O tempo do Mac fica separado em `mac_elapsed_s`.

Em ambos os modos, o teste parou em `70018EE8`, no delay slot, com `RspStart(0)`, após **70.810.542 instruções** e 38 varreduras do VI. A assinatura FNV-1a da RDRAM foi `e8b02d88`. A saída de vídeo ainda estava desativada. A interface interativa do EBOOT também parou nesse PC e voltou ao menu ao pressionar círculo.

O descritor na DMEM do SP indicava uma tarefa de tipo 2, áudio, com 4.440 bytes de comandos. Na versão 0.3.0, o RSP em HLE processa a lista e sinaliza a conclusão ao jogo.

| Identificação | SHA-256 |
| --- | --- |
| ROM em formato z64 | `2cdcec8a9f0cb6e36337f3ee39d8ad105dc8afa6ba1c02d466e8f5b771f9a162` |
| Fontes da build de teste | `7c0f33958a76c0956cd5e1052697c9452978bc3ed3783e2bdb2a76ef9f2e8817` |
| EBOOT | `9852f7bbf20d347372a0d2f19d9b38a0478a1bf16af53e43cc183dd35d8d8264` |

## Como aferir a meta

Para medir desempenho durante a missão, adapte a sequência [GoldenEye Dam](../tests/headless/goldeneye-dam.json) ao frontend Rust. Confirme visualmente a entrada em Dam antes de iniciar a coleta. Use a mesma sequência de movimento por 30 segundos após o carregamento, sem pular quadros, e registre modelo, clock, áudio e configuração.

Conte os quadros novos do jogo efetivamente apresentados, excluindo reapresentações do mesmo quadro. Registre também a velocidade da simulação, as varreduras do VI e os intervalos entre quadros. A medição no PPSSPP serve de referência para regressões. A meta final exige repetir o percurso no PSP físico.
