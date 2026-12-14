# ALVR Lite: relatório de auditoria

Base: ALVR `master` em `2945d90e` (versão 21.0.0-dev14), cerca de 36 mil linhas de Rust e 42 mil de
C++ (incluindo SDKs de terceiros).

## 1. Escopo e método

A auditoria seguiu o caminho de cada frame e de cada amostra de rastreamento, que é onde um
milissegundo perdido vira queda de FPS ou travamento:

```
SteamVR → OvrDirectModeComponent (Present) → FrameRender (composição, FFR, cor) → CEncoder
→ VideoEncoder* → alvr_send_video_nal (FFI) → ServerCoreContext::send_video_nal → canal
→ thread de envio → StreamSender (UDP/TCP) → rede → MultiplexedUdpReader (Quest)
→ StreamReceiver → decoder (MediaCodec) → compositor OpenXR → tela

Quest: rastreamento → UDP → tracking_loop → TrackingManager → evento Tracking
→ server_openvr (predição) → SetTracking → SteamVR
```

Arquivos lidos integralmente ou nas partes relevantes: `server_core/{lib,connection,bitrate,
statistics,c_api,web_server,logging_backend}.rs`, `server_core/tracking/mod.rs`,
`server_io/lib.rs`, `sockets/stream_socket/{mod,udp}.rs`, `events/lib.rs`, `session/settings.rs`,
`server_openvr/src/{lib,tracking,vsync}.rs`,
`server_openvr/cpp/platform/win32/{CEncoder,VideoEncoderVPL,VideoEncoderAMF (Transmit),
FrameRender (Startup),OvrDirectModeComponent (Present/CopyTexture)}.cpp`, `shared/d3drender.cpp`,
`client_core/{connection.rs,video_decoder/android.rs}`, `client_openxr/{stream,interaction}.rs`
(rastreamento), e o dashboard (presets e estatísticas).

**Não** foram auditados em profundidade: o pipeline Linux de codificação (Vulkan/VAAPI), os SDKs
de terceiros (AMF, NVENC SDK, picojson), áudio, ADB, launcher, e o caminho TCP. Não houve
profiling no hardware alvo (MX350/Quest 3): não estava disponível. Os gargalos abaixo foram
identificados por leitura de código e confirmados com micro-benchmarks quando possível.

Vazamentos de memória: nenhum encontrado nos caminhos revisados (Rust com posse explícita; no C++
revisado, os recursos D3D11 usam `ComPtr`/`CComPtr` e o bitstream do VPL é liberado em
`Shutdown`). Isso não é uma garantia para o código não revisado.

## 2. Gargalos encontrados

Legenda: **Corrigido**, **Mitigado**, **Documentado** (identificado e deixado como está, com o
motivo).

### 2.1 MX350 sem NVENC: codificação por software no caminho crítico (Corrigido, Windows)

- `CEncoder::Initialize` tenta AMF → NVENC → VPL **no dispositivo da GPU que renderiza** e então x264
  na CPU (só com `--gpl`).
- A MX350 não tem NVENC. O VPL recebe o `ID3D11Device` da NVIDIA (`MFXVideoCORE_SetHandle`) e não
  consegue usar o Quick Sync da iGPU.
- `OvrDirectModeComponent::CopyTexture` chama `WaitForEncode()` antes de compor o próximo frame:
  o tempo de codificação soma no tempo de frame do compositor.

Correção: `VideoEncoderCrossAdapter` (novo). Seleciona o adaptador Intel/AMD que não é o de
renderização, cria um dispositivo D3D11 nele, copia o frame (GPU → staging → CPU → staging → GPU) e
usa o `VideoEncoderVPL`/`VideoEncoderAMF` existentes nesse dispositivo. Sinaliza `encodeFinished`
logo após a leitura (`CEncoder::SignalSourceConsumed`), e o `CEncoder::Run` não sinaliza de novo
nesse caso (senão o compositor poderia sobrescrever um frame ainda não lido).

Custo estimado (não medido): leitura de ~2 MP RGBA (8 MB) por PCIe x4 + cópia de memória: alguns
ms, contra 10–20+ ms de x264 em CPU de notebook. Melhoria possível: converter para NV12 na MX350
antes da leitura (62% menos bytes); não feito porque o shader YUV existente é do caminho HDR
(BT.2020) e exigiria validar cores no cliente.

### 2.2 Gravação de `session.json` segurando o lock global (Corrigido)

`SessionLock::drop`, `set_session_values` e `update_client_connections` (`server_io/src/lib.rs`)
serializavam o JSON inteiro e gravavam no disco **com o `SESSION_MANAGER` travado para escrita**.
Esse lock é lido em todo frame: `is_streaming` (thread de envio de vídeo, por pacote),
`send_video_nal` (2× por frame, thread do codificador), `get_dynamic_encoder_params`,
`report_present`, `wait_for_vsync`, e o loop de rastreamento. Qualquer alteração de configuração ou de
estado de conexão bloqueava esses caminhos pelo tempo de uma gravação em disco (ms ou mais em HD,
antivírus, OneDrive).

Correção: `server_io/src/session_writer.rs`, uma thread que grava em segundo plano, mantém só o
snapshot mais recente, grava em arquivo temporário e renomeia (sem `session.json` truncado em queda
de energia), com `flush()` no desligamento do driver e no `Drop` do gerenciador.

### 2.3 Eventos de estatística por frame: JSON → log → JSON (Corrigido)

`alvr_events::send_event` fazia `info!(json)`; o backend de log (`logging_backend.rs`) **re-parseava
o JSON**, recriava o evento, formatava a linha e escrevia no log (stdout ou arquivo), por frame. Isso
acontecia dentro de `StatisticsManager::report_statistics`, com o lock de estatísticas preso; o
mesmo lock é usado por `send_video_nal` (thread do codificador) e por `report_composed/present`
(compositor).

Correção: `set_high_frequency_event_sink`: `GraphStatistics`, `StatisticsSummary` e
`HardwareTelemetry` vão direto para o broadcast do WebSocket. Eventos opcionais de depuração
(tracking, botões, haptics) continuam no log como antes.

### 2.4 Cópia completa das configurações por frame e por amostra de rastreamento (Corrigido)

`alvr_server_core::settings()` clona a árvore inteira de `Settings`. Era chamada a cada evento de
rastreamento (`server_openvr/src/lib.rs`) e a cada `WaitForVSync` (compositor). O loop de
rastreamento também clonava `ControllersConfig` por pacote. Correção: `Settings` dentro de um
`Arc` (`settings_arc()`, `with_settings()`).

### 2.5 Recepção UDP: duas syscalls por fragmento (Corrigido; PC e Quest)

`MultiplexedUdpReader::recv` fazia `recv(MSG_PEEK)` do prefixo e depois `recv()` direto no destino.
Um frame de vídeo de 100 KB tem ~73 fragmentos de 1400 bytes → ~146 syscalls por frame no Quest. Agora
é um `recv()` num buffer de 64 KB seguido de `memcpy` do fragmento, que é mais barato que uma
syscall. Também: bitmap no lugar de `HashSet` para os fragmentos recebidos e limite para contagens de
fragmentos corrompidas (antes um prefixo corrompido podia reservar memória enorme).

### 2.6 Envio: memset do frame inteiro (Corrigido)

`StreamSender::send_header_with_payload` usava `get_buffer`, que redimensiona com zeros a área do
payload, e depois copiava o payload por cima. Agora o payload é anexado direto.

### 2.7 Rastreamento (Corrigido)

- O evento `Tracking` (que dispara o envio das poses ao SteamVR) era emitido depois do reconhecimento
  de gestos de mão; agora sai antes.
- `report_device_motions` criava um `HashMap` com 11 entradas por pacote de rastreamento; agora a
  configuração é resolvida por dispositivo.

### 2.8 Sobrepredição dos controles (Corrigido, configurável)

Controles são amostrados no instante atual no Quest e extrapolados linearmente pela latência
motion-to-photon inteira: parte no servidor (`DeviceMotion::predict`) e parte no SteamVR
(`poseTimeOffset`), limitada só por `max_prediction_ms` = 100 ms. Com latência alta (comum em
hardware fraco), a extrapolação ultrapassa o fim de movimentos rápidos. Quando a latência era menor
que a parte do SteamVR, o servidor extrapolava **para trás** para compensar.

Correção: `plan_controller_prediction` (`server_core/src/tracking/prediction.rs`), com escala e
limite configuráveis em tempo real; sem extrapolação para trás. Com os padrões, o total é igual ao
original (testado).

### 2.9 Thread de saída do decodificador no Quest (Corrigido)

`dequeue_output_buffer(1 ms)` em loop: ~1000 despertares por segundo mesmo sem frames. A chamada
retorna assim que há um frame decodificado, então o timeout só afeta a frequência de despertar
ocioso: passou para 8 ms.

### 2.10 Sem consciência térmica e sem telemetria de hardware (Corrigido)

Novo `server_core/src/hardware_monitor.rs` (NVML dinâmico + sysinfo) e governador térmico com
histerese que reduz o bitrate. Ver [ALVR-LITE.md](../../ALVR-LITE.md#5-governador-térmico-e-telemetria).

### 2.10a Rodada 2: achados específicos para MX350 + i7 de 11ª geração (Corrigido)

- **Bitrate do Quick Sync (VPL) estourava acima de ~65 Mbps.** `mfxInfoMFX::TargetKbps` é de 16 bits;
  o ALVR escrevia `bitrate_bps / 1000` direto, então 100 Mbps virava ~34 Mbps. Agora usa
  `BRCParamMultiplier`. Também: buffer VBV de ~1,1 frame (como o AMF já fazia), sem quadros B, sem
  quadros-chave periódicos, e IDR forçado marcado como I|REF|IDR, como no padrão de GOP da própria VPL.
- **Caminho entre GPUs ainda prendia o compositor durante a transferência.** Agora o compositor é
  liberado assim que a cópia é enfileirada; a leitura usa `Map` sem espera bloqueante, para não
  segurar o lock do dispositivo D3D11 enquanto o compositor trabalha.
- **Dashboard redesenhava a cada evento do servidor** (`data_sources.rs`), ou seja ~72 vezes por
  segundo durante o jogo, além de os gráficos pedirem redesenho contínuo. Agora: 4 Hz para eventos de
  estatística.
- **Servidor web com uma thread por núcleo lógico** (8 num i7 de 4 núcleos). Agora 2.
- **Temperatura no Windows:** zonas térmicas ACPI via contadores PDH, sem administrador.
- **Núcleo mais carregado:** com 4 núcleos, um núcleo saturado limita o FPS mesmo com uso médio baixo.

### 2.11 Perda de pacotes não aparecia em lugar nenhum (Mitigado)

O protocolo não informa perda de pacotes ao servidor; o cliente só pede IDR. Agora o servidor
calcula, por segundo, frames codificados x frames com estatísticas recebidas do headset (perda
estimada: rede + descarte no decodificador), pedidos de IDR e descartes no servidor. Mudar o
protocolo daria um número exato, mas quebraria a compatibilidade com clientes originais.

### 2.12 Painel de estatísticas com amostras instantâneas (Mitigado)

`StatisticsSummary` usa os valores de um único frame a cada 500 ms (números "pulam"). O painel Live
monitor usa médias dos últimos 72 frames e calcula o 1% low.

### 2.13 Itens documentados e não alterados

| Item | Motivo |
|---|---|
| Duas cópias do frame codificado por frame (`alvr_send_video_nal` faz `to_vec`, depois cópia para o buffer do socket) | ~100 KB × 2 de `memcpy` (dezenas de µs). Eliminar exige o codificador C++ escrever direto no buffer do socket (há um `todo` no upstream): mudança de FFI de alto risco para ganho pequeno. |
| Resolução/codec/foveation exigem reiniciar o SteamVR | Limitação do SteamVR e da criação do codificador. O governador usa bitrate e recomenda perfil. |
| VPL força HEVC | Bug conhecido do upstream com IDR em H.264 no VPL. |
| Codificação entre adaptadores só no Windows | No Linux exigiria compartilhar memória Vulkan/DMA-BUF entre dispositivos diferentes; não implementado. |
| `max_buffering_frames` = 2 no cliente | Menos buffer reduz latência mas aumenta travadas em Wi-Fi; mantido. |
| Buscas lineares no histórico de estatísticas | O histórico é pequeno e o frame procurado está no início da fila. |
| Composição do ALVR por cima do SteamVR (camadas + FFR + cor) | Necessária. A correção de cor (passada extra na GPU) é desligada nos perfis. |

## 3. Resultados medidos

Ambiente: container Linux, Intel Xeon 2,3 GHz, 4 vCPU, SSD virtual; Rust 1.97.1, `--release`.
Os intervalos mostram o menor e o maior valor de 3 a 4 execuções consecutivas de cada benchmark. **São medidas de componentes isolados, não de FPS em VR.**

| Medida | ALVR original | ALVR Lite | Como |
|---|---|---|---|
| Recepção UDP de um frame de 100 KB (73 fragmentos de 1400 B), loopback | 40,0–41,3 µs (média 40,4) | 22,7–25,1 µs (média 24,1; −40%) | `bench_udp_receive_video_frames`, mesmo teste nas duas árvores |
| Tempo preso no lock global por gravação de `session.json` | média 140–152 µs, máx. 507–688 µs | média ~1 µs, máx. 49–79 µs | `bench_session_save_lock_hold_time` |
| Custo por evento de estatística (sem contar a escrita no log) | 1,38–1,40 µs | 12–13 ns | `bench_statistics_event_paths` |
| Acesso às configurações (sessão padrão) | 133–157 ns (clone) | 12 ns (Arc) | `bench_settings_access` |

Leitura honesta: em SSD rápido o efeito do `session.json` é pequeno; o ganho real aparece em disco
lento ou sob antivírus, onde uma gravação pode levar milissegundos e causava travadas. O custo das
configurações também é pequeno com a sessão padrão e cresce com mapeamentos de botões e propriedades
extras. O ganho de recepção UDP importa mais no Quest, onde a syscall é relativamente mais cara.

O impacto no que você realmente sente (FPS, 1% low, latência, temperatura) depende sobretudo do
item 2.1 e só pode ser medido no seu notebook: veja
[tools/alvr-lite-bench](../../tools/alvr-lite-bench/README.md).

## 4. Testes automatizados adicionados

- `alvr_sockets`: reassemblagem de pacotes multi-fragmento e descarte de datagramas corrompidos.
- `alvr_server_io`: gravação assíncrona com coalescência e `flush`.
- `alvr_server_core`: predição dos controles (5 casos), governador térmico (escalada, histerese,
  throttling, sanitização), multiplicador de bitrate.
- `alvr_dashboard`: cada perfil aplicado pelo mesmo caminho do servidor
  (`set_session_values`), reconhecido de volta, e mudança manual → Custom.
- `tools/alvr-lite-bench/test_alvr_bench.py`: gravador e comparador contra um servidor WebSocket
  sintético.

## 5. Próximos passos sugeridos (após medir no hardware)

1. Medir o caminho entre adaptadores na MX350 e, se a leitura for significativa, converter para NV12
   na GPU antes da leitura.
2. Se o tempo do jogo (`game_ms`) dominar, só reduzir resolução/gráficos resolve; o ALVR não acelera
   a renderização do jogo.
3. Se a rede dominar: Wi-Fi 6 dedicado, ou USB.
4. Considerar upscaling no headset (Snapdragon GSR, opção `video.upscaling`), renderizando abaixo de
   1280 por olho no PC. Não ativado nos perfis porque não foi testado no Quest 3.
