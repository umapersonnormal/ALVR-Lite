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
AMD VCN via AMF) e codificado lá por hardware. O compositor é liberado assim que a cópia é
**enfileirada** na GPU (o D3D11 executa os comandos em ordem, então o próximo frame só é desenhado
depois que a cópia leu a textura): a transferência pelo PCIe, a cópia pela CPU e a codificação na
iGPU acontecem em paralelo com o próximo frame, fora do caminho crítico. Esse caminho só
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
| Vídeo (Windows) | Compositor liberado assim que a cópia é enfileirada; leitura sem segurar o lock do D3D11 | Não (precisa do hardware) |
| Vídeo (Windows, Intel) | Bitrate do Quick Sync acima de ~65 Mbps não "dá mais a volta" (campo de 16 bits); buffer de ~1 frame; sem quadros B nem quadros-chave periódicos | Não (precisa do hardware) |
| CPU | Dashboard redesenha a 4 Hz durante o jogo, em vez de ~72 Hz | Não isolado |
| CPU | Servidor web com 2 threads em vez de 1 por núcleo lógico | Não isolado |
| Rede (PC e Quest) | Recepção UDP com 1 syscall por fragmento em vez de 2 | Sim: −40% no tempo de recepção |
| Rede | Envio sem zerar o buffer do frame antes de copiar | Não isolado (ganho pequeno) |
| Travamentos | `session.json` gravado em thread de fundo, fora do lock global usado por frame | Sim: 140–150 µs → ~1 µs (máx. 690 µs → 80 µs) por gravação, em SSD |
| Travamentos | Eventos de estatística por frame sem ida e volta JSON nem escrita no log | Sim: 1,4 µs → 12 ns por evento (+ a escrita evitada) |
| CPU | Sem cópia completa das configurações por frame / por amostra de rastreamento | Sim: ~140 ns → 12 ns por acesso |
| Rastreamento | Poses enviadas ao SteamVR antes do reconhecimento de gestos; sem HashMap por pacote | Não isolado |
| Rastreamento | Escala e limite de predição dos controles (tempo real) | Testes unitários |
| Quest | Thread de saída do decodificador acorda ~8× menos quando ociosa | Não (precisa do headset) |
| Térmico | Telemetria de hardware + governador térmico adaptativo; temperatura no Windows via contadores de desempenho (sem administrador); núcleo de CPU mais carregado | Testes unitários |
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
| Foveated encoding | Forte | Médio | Leve | Leve |
| Bitrate | Adaptativo, 10–40 Mbps | 10–70 Mbps | 10–90 Mbps | 10–100 Mbps |
| Ampliação no headset (Snapdragon GSR) | 1,5× | 1,3× | Desligada | Desligada |
| Preset do codificador | Speed | Speed | Speed | Balanced |
| 10 bits / HDR | Desligado | Desligado | Desligado | Desligado |
| Correção de cor no PC | Desligada | Desligada | Desligada | Desligada |
| Limite de predição dos controles | 50 ms | 50 ms | 60 ms | Original |
| Governador térmico | Ligado | Ligado | Ligado | Ligado |
| Face/body tracking, VMC, multimodal | Desligados | Mantidos | Mantidos | Mantidos |

**Ideia dos perfis:** na MX350, o que custa FPS é a resolução em que o jogo é renderizado. A
nitidez vem de coisas que quase não custam nada ao PC quando o vídeo é codificado por hardware:
bitrate maior, foveated encoding mais leve e ampliação com nitidez feita pelo próprio Quest 3 (GSR).
O Ultra Performance mantém o foveated encoding forte para continuar leve mesmo se o vídeo acabar
codificado na CPU.

Para o seu objetivo (mesmo FPS que você tinha no mínimo, com imagem mais nítida): comece em **Ultra
Performance**. Se os 72 FPS ficarem estáveis e o Live monitor mostrar a MX350 abaixo de ~85% de uso,
passe para **Performance**. A parte ainda não testada no Quest é a ampliação GSR: se
o headset perder frames (FPS do headset abaixo de 72 com o do streamer em 72), desligue em
Video → Upscaling.

Gráficos dentro do jogo: **Beat Saber** com bloom, fumaça e espelhos desligados e antisserrilhamento
baixo; **Gorilla Tag** já é leve.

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

Temperatura da CPU no Windows: o ALVR Lite lê as zonas térmicas ACPI pelos contadores de desempenho
do Windows ("Thermal Zone Information"), que não exigem administrador. Na maioria dos notebooks a
zona mais quente acompanha o pacote da CPU, que nos Intel inclui a GPU integrada (Iris Xe). Não é o
sensor exato do núcleo; se o notebook não expuser zonas térmicas, aparece "n/a". A ferramenta de
benchmark também lê pelo LibreHardwareMonitor (opção `--lhm`).

O painel mostra também o **núcleo de CPU mais carregado**: num processador de 4 núcleos, um único
núcleo no limite (a thread principal do jogo) derruba o FPS mesmo com o uso médio baixo.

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

## 7. Recomendações para MX350 + i7 de 11ª geração (4 núcleos, Iris Xe) + Quest 3

### Qual GPU roda o quê: configuração A ou B

O ALVR cria o dispositivo gráfico dele no adaptador `adapter_index` (padrão 0), e o compositor do
SteamVR **precisa estar na mesma GPU** (senão ele falha ao abrir a textura compartilhada). No Windows,
a ordem das GPUs muda conforme a preferência de cada programa em **Configurações → Sistema → Tela →
Gráficos**. Use a mesma opção para `vrserver.exe`, `vrcompositor.exe` e o jogo:

- **Configuração A (recomendada para começar):** os três em **Alto desempenho** (MX350). O jogo
  renderiza na MX350 e o ALVR Lite codifica na Iris Xe. No log devem aparecer
  `Using NVIDIA GeForce MX350 as primary graphics adapter` e `CrossAdapter: ... hardware encoding on
  ...Iris(R) Xe...`.
- **Configuração B (vale testar):** os três em **Economia de energia** (Iris Xe). Tudo roda na Iris
  Xe, que em jogos fica na mesma faixa da MX350; não há cópia entre GPUs, a MX350 fica desligada (menos
  calor) e não há o limite de 2 GB de VRAM. Desvantagem: CPU e Iris Xe dividem os ~28 W do processador.
  No log deve aparecer `VPL: using api version ...`.

Compare A e B com a [ferramenta de benchmark](tools/alvr-lite-bench/README.md) no mesmo jogo.

### Configurações que valem mais que código

- **SteamVR → Configurações → Vídeo → Resolução de renderização: Personalizada, 100%** (inclusive por
  aplicativo). No modo "Auto" o SteamVR escolhe a resolução sozinho e pode anular o perfil.
- **SteamVR Home desligado** e janela "VR View" (espelho) fechada.
- Feche o dashboard do ALVR ou deixe-o minimizado durante o jogo; feche navegador; desative a
  aceleração de hardware do Discord e o overlay da Steam.
- Desligue o microfone em Audio se você não usa.
- Memória em **dual channel** (Gerenciador de Tarefas → Desempenho → Memória: "Slots usados: 2"). Sem
  isso a Iris Xe perde boa parte do desempenho (importa nas duas configurações, porque ela codifica o
  vídeo).
- Driver da Intel atualizado (o Quick Sync moderno, oneVPL, vem com ele).
- Notebook **na tomada**, plano de energia "Melhor desempenho".
- **Não limite o turbo da CPU por padrão.** Com 4 núcleos isso pode derrubar o FPS em jogos que
  dependem da CPU. Só teste se o Live monitor mostrar a MX350 com throttling térmico enquanto a CPU
  sobra.
- Rede: PC no **cabo** até o roteador; Quest em Wi-Fi 5 GHz (Wi-Fi 6/6E melhor), roteador perto. Ou
  cabo USB (o ALVR usa TCP automaticamente em conexão com fio).
- Calor: base com ventilação e saídas de ar desobstruídas fazem mais diferença que qualquer ajuste de
  software. Não desative proteções térmicas.

## 8. Baixar pronto (GitHub Actions)

Todo push neste repositório dispara o workflow **ALVR Lite build**
(`.github/workflows/alvr-lite-build.yml`), que compila no Windows o mesmo pacote do release oficial
e o APK do Quest. Para baixar: aba **Actions** do repositório → execução mais recente com ✓ → seção
**Artifacts**:

- `alvr-lite-streamer-windows`: contém `alvr_streamer_windows.zip`. Extraia numa pasta fixa (ex.:
  `C:\ALVR-Lite`) e rode `ALVR Dashboard.exe`. O assistente configura firewall e driver na primeira
  execução. Se o ALVR original estiver instalado, feche o SteamVR e, no dashboard do ALVR Lite, aba
  **Installation → Registered drivers**, clique em **Remove** no driver do ALVR original e depois em
  **Register ALVR driver**. Só um driver do ALVR pode ficar registrado. Para voltar ao original, faça o
  inverso pelo dashboard dele.
- `alvr-lite-client-quest`: contém `alvr_client_android.apk`. Também é publicado solto nas
  **Releases** do repositório. Com o modo desenvolvedor ativo, dá para instalar **direto no Quest**:
  baixe o `.apk` pelo navegador do Quest, abra-o no app Arquivos e escolha o instalador de pacotes
  (confirmado por um usuário no Quest 3). Pelo PC também funciona: `adb install -r
  alvr_client_android.apk` ou SideQuest. Se
  a instalação de uma versão nova falhar com `INSTALL_FAILED_UPDATE_INCOMPATIBLE`, desinstale o ALVR
  Lite antigo do Quest antes (a chave de assinatura muda quando o cache do Actions expira).

## 9. Compilação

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

## 10. Atualização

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

## 11. Testes

```bash
cargo test -p alvr_sockets -p alvr_server_io -p alvr_server_core -p alvr_dashboard
python tools/alvr-lite-bench/test_alvr_bench.py
# micro-benchmarks
cargo test --release -p alvr_sockets -p alvr_server_io -p alvr_events -- --ignored --nocapture
```

## 12. Licença

O ALVR é distribuído sob a licença MIT ([LICENSE](LICENSE)), Copyright (c) 2018-2019 polygraphene e
(c) 2020-2024 alvr-org. O ALVR Lite mantém a mesma licença e os avisos de copyright originais;
componentes de terceiros mantêm suas licenças (`about.toml`, `alvr/server_openvr/LICENSE`, AMF, NVENC
SDK, OpenVR). Builds com `--gpl` incluem FFmpeg/x264 e ficam sob GPLv2.

O ALVR original [não aceita contribuições feitas com IA](CONTRIBUTING.md#ai-policy). Este fork é de
uso pessoal; não envie estas mudanças como pull request para o alvr-org.
