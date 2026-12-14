# ALVR Lite

Fork do [ALVR](https://github.com/alvr-org/ALVR) focado em PCVR em hardware fraco: notebooks com
GPU de entrada (alvo principal: **GeForce MX350 2 GB + Meta Quest 3 a 72 Hz**), fonte limitada e
problemas de temperatura.

> **Estado:** as mudanças compilam e passam nos testes automatizados (Linux). O código C++ do
> Windows passou numa checagem de sintaxe com MinGW, mas **nada foi testado ainda num headset
> real nem numa MX350**. Os ganhos medidos abaixo são micro-benchmarks de componentes. O ganho
> real em FPS/latência no seu notebook precisa ser medido com a ferramenta incluída
> ([tools/alvr-lite-bench](tools/alvr-lite-bench/README.md)).

Documentos:

- [Relatório de auditoria](docs/alvr-lite/AUDITORIA.md): gargalos encontrados, o que foi corrigido
  e o que não foi (e por quê).
- [Benchmarks](tools/alvr-lite-bench/README.md): como comparar ALVR original x ALVR Lite no seu
  notebook.

---

## 1. O ponto mais importante: a MX350 não tem codificador de vídeo

A GeForce MX350 é um chip GP107 com o **NVENC desativado de fábrica** (a matriz oficial da NVIDIA
lista 0 NVENC para ela). O ALVR original tenta AMF → NVENC → Quick Sync (VPL) na GPU que renderiza o
jogo e, como todos falham na MX350, cai para **x264 na CPU** (só em builds `--gpl`; sem `--gpl` o
streaming nem inicia). Codificar vídeo de VR na CPU de um notebook:

- costuma levar mais que um intervalo de frame (13,9 ms a 72 Hz);
- fica no caminho crítico: o compositor do ALVR espera o codificador terminar antes de compor o
  próximo frame (`OvrDirectModeComponent::CopyTexture` → `WaitForEncode`);
- é uma das maiores fontes de calor e consumo do notebook.

**ALVR Lite adiciona codificação entre adaptadores** (`VideoEncoderCrossAdapter`): o jogo continua
renderizando na MX350, o frame composto é copiado para a GPU integrada (Intel Quick Sync via VPL, ou
AMD VCN via AMF) e codificado lá por hardware. O compositor é liberado logo após a leitura do frame,
então a codificação na iGPU acontece em paralelo com a composição do frame seguinte. Esse caminho só
é usado quando nenhum codificador funciona na GPU principal, então não muda nada em PCs que já
funcionavam.

Requisitos: a GPU integrada precisa estar ativa (notebooks Optimus normalmente têm) e com driver
instalado. No Intel, o Quick Sync via VPL usa HEVC (o ALVR original força HEVC no VPL por um bug com
H.264); o Quest 3 decodifica HEVC sem problema.

Confira no log do ALVR (aba Logs ou `session_log.txt`) qual codificador foi escolhido. A linha
`CrossAdapter: rendering on the main GPU, hardware encoding on ...` confirma o caminho novo.

## 2. O que mudou

| Área | Mudança | Medido? |
|---|---|---|
| Vídeo (Windows) | Codificação por hardware na iGPU quando a GPU principal não tem codificador | Não (precisa do hardware) |
| Vídeo (Windows) | Compositor liberado logo após a leitura do frame no caminho entre adaptadores | Não (precisa do hardware) |
| Rede (PC e Quest) | Recepção UDP com 1 syscall por fragmento em vez de 2 | Sim: −40% no tempo de recepção |
| Rede | Envio sem zerar o buffer do frame antes de copiar | Não isolado (ganho pequeno) |
| Travamentos | `session.json` gravado em thread de fundo, fora do lock global usado por frame | Sim: 140–150 µs → ~1 µs (máx. 690 µs → 80 µs) por gravação, em SSD |
| Travamentos | Eventos de estatística por frame sem ida e volta JSON nem escrita no log | Sim: 1,4 µs → 12 ns por evento (+ a escrita evitada) |
| CPU | Sem cópia completa das configurações por frame / por amostra de rastreamento | Sim: ~140 ns → 12 ns por acesso |
| Rastreamento | Poses enviadas ao SteamVR antes do reconhecimento de gestos; sem HashMap por pacote | Não isolado |
| Rastreamento | Escala e limite de predição dos controles (tempo real) | Testes unitários |
| Quest | Thread de saída do decodificador acorda ~8× menos quando ociosa | Não (precisa do headset) |
| Térmico | Telemetria de hardware + governador térmico adaptativo | Testes unitários |
| Interface | Perfis Ultra Performance / Performance / Balanced / Quality / Custom | Testes unitários |
| Interface | Painel "Live monitor" na aba Statistics | — |
| Benchmark | Ferramenta para gravar e comparar execuções | Autoteste |

Micro-benchmarks executados num container Linux (Intel Xeon 2,3 GHz, 4 vCPU), `cargo test --release
-- --ignored --nocapture`, 3 execuções cada. Valores do seu notebook e do Quest serão diferentes. Os
detalhes estão na [auditoria](docs/alvr-lite/AUDITORIA.md#3-resultados-medidos).

## 3. Perfis

Na aba **Settings → Presets → Performance profile**. Mudam vários ajustes de uma vez; exigem
reiniciar o SteamVR (o dashboard avisa). Se você mudar algo manualmente depois, o perfil aparece como
**Custom** (escolher Custom não altera nada).

| | Ultra Performance | Performance | Balanced | Quality |
|---|---|---|---|---|
| Resolução por olho (jogo e stream) | 1280 | 1536 | 1856 | 2144 (padrão do ALVR) |
| Taxa | 72 Hz | 72 Hz | 72 Hz | 72 Hz |
| Codec preferido | H.264 | H.264 | HEVC | HEVC |
| Foveated encoding | Forte | Forte | Médio | Leve |
| Bitrate | Adaptativo, 10–30 Mbps | 10–45 Mbps | 10–70 Mbps | 10–100 Mbps |
| Preset do codificador | Speed | Speed | Speed | Balanced |
| 10 bits / HDR | Desligado | Desligado | Desligado | Desligado |
| Correção de cor no PC | Desligada | Desligada | Desligada | Desligada |
| Nitidez no headset (grátis para o PC) | Ligada | Ligada | Desligada | Desligada |
| Limite de predição dos controles | 50 ms | 50 ms | 60 ms | Original |
| Governador térmico | Ligado | Ligado | Ligado | Ligado |
| Face/body tracking, VMC, multimodal | Desligados | Mantidos | Mantidos | Mantidos |

Sugestão para a MX350: comece em **Ultra Performance**, meça, e suba um nível só se a MX350 ficar
abaixo de ~85% de uso com 72 FPS estáveis. Reduza também os gráficos dentro do jogo: a renderização
do jogo é quase sempre o maior custo, e o ALVR não controla isso.

## 4. O que pode mudar em tempo real (sem reiniciar o SteamVR)

| Ajuste | Tempo real? |
|---|---|
| Bitrate (modo, limites, multiplicador do governador térmico) | Sim |
| Predição dos controles (escala, limite), velocity cutoff, offsets | Sim |
| Governador térmico (limites, histerese, multiplicadores) | Sim |
| Pós-processamento no headset (nitidez/supersampling), passthrough | Sim |
| Frame pacing do servidor | Sim |
| Resolução (jogo ou stream), taxa de atualização | **Não**: o SteamVR lê na inicialização |
| Codec, preset do codificador, foveated encoding, 10 bits, HDR | **Não**: o codificador é criado na inicialização |

Por isso o "ajuste dinâmico" do ALVR Lite atua em tempo real só no **bitrate**, e para
resolução/FPS ele **recomenda** um perfil mais leve (aviso no painel Live monitor) em vez de
alternar sozinho, o que exigiria reiniciar o SteamVR no meio do jogo. A resolução de renderização
do jogo é decidida pelo SteamVR e pelo próprio jogo; o driver não consegue mudá-la de forma
confiável durante a execução.

## 5. Governador térmico e telemetria

Ativado por padrão em **Video → Adaptive thermal governor**. Uma thread de baixa prioridade, uma vez
por segundo:

- lê a GPU NVIDIA via NVML (carregada dinamicamente, sem dependência obrigatória): temperatura,
  limite de slowdown, uso, VRAM, consumo, clocks e motivos de throttling (térmico/energia);
- lê CPU (uso, frequência, temperatura quando o sistema expõe) e RAM;
- calcula a saúde do stream: frames codificados x confirmados pelo headset (perda %), pedidos de IDR,
  frames descartados no servidor.

Níveis Normal → Warm → Hot → Critical (padrões GPU 80/86/92 °C, CPU 85/92/97 °C). Subir de nível é
imediato; descer é um nível por vez, só com a temperatura 4 °C abaixo do limite e depois de 15 s no
nível, para não oscilar. Cada nível multiplica o bitrate (0,85 / 0,7 / 0,5). Throttling da GPU conta
como pelo menos Warm.

**O governador nunca mexe em clocks, ventoinhas, limites de energia ou proteções do hardware.** Ele
só reduz a carga gerada pelo próprio ALVR.

Temperatura da CPU no Windows: o Windows não expõe esse sensor para programas comuns; o ALVR só
consegue ler se o ACPI thermal zone estiver disponível. A ferramenta de benchmark consegue ler via
LibreHardwareMonitor (opção `--lhm`).

O painel **Statistics → Live monitor** mostra FPS (média e 1% low), tempo do jogo, codificação, rede,
decodificação, latência total, bitrate, perda de frames, temperaturas, VRAM, clocks, consumo,
throttling, estado do governador e recomendações.

## 6. Rastreamento e predição

Em **Headset → Controllers**:

- **Prediction scale (ALVR Lite)**: fração da latência usada para extrapolar os controles. 1,0 = ALVR
  original; 0 = sem predição adicional (o controle mostra a última pose medida pelo headset).
- **Maximum controller prediction (ALVR Lite)**: limite total da extrapolação, em ms.

Os controles do ALVR são extrapolados linearmente pela latência motion-to-photon inteira (até
100 ms). Com latência alta, a extrapolação ultrapassa o fim de movimentos rápidos: é o efeito de
"braço esticado" ou "swing exagerado". O limite corrige isso quando a latência está alta e não muda
nada quando ela está baixa. A predição da cabeça não foi alterada (o Quest reprojeta com base nela).

Nada foi feito que altere o comportamento do jogo além da pose do controle já enviada pelo ALVR
original; não há interação com sistemas anticheat.

## 7. Recomendações para MX350 + Quest 3

- Notebook **na tomada**, plano de energia "Melhor desempenho", e o carregador original (80 W).
- Painel de controle da NVIDIA → Configurações 3D → Configurações de programa: `vrserver.exe`,
  `vrcompositor.exe` e o executável do jogo em **Processador NVIDIA de alto desempenho**. A iGPU
  continua ativa para a codificação.
- Rede: PC no **cabo** até o roteador; Quest em Wi-Fi 5 GHz (Wi-Fi 6/6E melhor), roteador perto.
  Ou cabo USB (o ALVR usa TCP automaticamente em conexão com fio).
- Jogos: Beat Saber com gráficos baixos e bloom desligado; Gorilla Tag é leve; VRChat: limite de
  performance de avatares baixo, espelhos desligados.
- Calor: base com ventilação e saídas de ar desobstruídas fazem mais diferença que qualquer ajuste de
  software. Não desative proteções térmicas.

## 8. Compilação

Pré-requisitos comuns: [rustup](https://rustup.rs) (a versão do Rust é fixada em
`rust-toolchain.toml` e instalada automaticamente) e Git.

```bash
git clone --recurse-submodules https://github.com/umapersonnormal/ALVR-Lite.git
cd ALVR-Lite
```

Se já clonou sem submódulos: `git submodule update --init --checkout --recursive`.

### Servidor no Windows

1. Instale o Visual Studio 2022 (ou Build Tools) com "Desenvolvimento para desktop com C++" e o
   Windows SDK, e o [Chocolatey](https://chocolatey.org/install).
2. Num terminal **como administrador** (a primeira vez instala dependências via Chocolatey):

   ```bat
   cargo xtask prepare-deps --platform windows
   cargo xtask build-streamer --release
   ```

   Opcional: `--gpl` nos dois comandos inclui o FFmpeg/x264 para codificação por software (último
   recurso). Com `--gpl` o pacote final fica sob GPLv2.
3. O resultado fica em `build\alvr_streamer_windows`. Execute `ALVR Dashboard.exe` e siga o
   assistente (ele registra o driver no SteamVR e configura o firewall).

### Servidor no Linux

Pacotes (Debian/Ubuntu; outras distros na [wiki](wiki/Building-From-Source.md)):

```bash
sudo apt install build-essential pkg-config libclang-dev libssl-dev libasound2-dev libjack-dev \
  libgtk-3-dev libvulkan-dev libunwind-dev yasm nasm curl libx264-dev libx265-dev libdrm-dev \
  libva-dev libpipewire-0.3-dev libspa-0.2-dev libxkbcommon-dev git
cargo xtask prepare-deps --platform linux --no-nvidia
cargo xtask build-streamer --release
```

Use `--no-nvidia` na MX350: no Linux o caminho NVIDIA do ALVR é o NVENC, que a MX350 não tem. O
caminho entre adaptadores (iGPU) foi implementado **só para Windows**; no Linux, com MX350, o ALVR
usa VAAPI se a GPU que roda o SteamVR tiver (normalmente não) ou cai para codificação por software.
Rodar o SteamVR na iGPU Intel/AMD com VAAPI é uma alternativa, mas o jogo também renderizaria nela.

### Cliente no Meta Quest 3

1. Instale o Android Studio (ou `sdkmanager`) com SDK Platform-Tools e o NDK, e defina
   `JAVA_HOME`, `ANDROID_HOME` e `ANDROID_NDK_HOME` (detalhes na
   [wiki](wiki/Building-From-Source.md#android-app-building)).
2. Compile:

   ```bash
   cargo xtask prepare-deps --platform android
   cargo xtask build-client --release
   ```

   O APK fica em `build/alvr_client_android/alvr_client_android.apk` (pacote `alvr.client.dev`,
   instala ao lado do ALVR da loja).
3. Ative o **modo desenvolvedor** do Quest (app Meta Horizon no celular), conecte por USB, aceite a
   depuração e instale:

   ```bash
   adb install -r build/alvr_client_android/alvr_client_android.apk
   ```

   Também funciona com o SideQuest. No Quest, o app aparece em Biblioteca → Fontes desconhecidas.

Use servidor e cliente ALVR Lite juntos. Misturar com o ALVR original da mesma versão conecta, mas
as otimizações do lado do headset só valem com o cliente Lite.

## 9. Atualização

```bash
git pull
git submodule update --init --recursive
cargo xtask build-streamer --release
cargo xtask build-client --release
adb install -r build/alvr_client_android/alvr_client_android.apk
```

Feche o SteamVR antes de substituir os arquivos do servidor. As configurações ficam em
`session.json` (na pasta do ALVR) e são preservadas; campos novos recebem valores padrão
automaticamente. Para voltar ao padrão, apague `session.json`.

## 10. Testes

```bash
cargo test -p alvr_sockets -p alvr_server_io -p alvr_server_core -p alvr_dashboard
python tools/alvr-lite-bench/test_alvr_bench.py
# micro-benchmarks
cargo test --release -p alvr_sockets -p alvr_server_io -p alvr_events -- --ignored --nocapture
```

## 11. Licença

O ALVR é distribuído sob a licença MIT ([LICENSE](LICENSE)), Copyright (c) 2018-2019 polygraphene e
(c) 2020-2024 alvr-org. O ALVR Lite mantém a mesma licença e os avisos de copyright originais;
componentes de terceiros mantêm suas licenças (`about.toml`, `alvr/server_openvr/LICENSE`, AMF, NVENC
SDK, OpenVR). Builds com `--gpl` incluem FFmpeg/x264 e ficam sob GPLv2.

O ALVR original [não aceita contribuições feitas com IA](CONTRIBUTING.md#ai-policy). Este fork é de
uso pessoal; não envie estas mudanças como pull request para o alvr-org.
