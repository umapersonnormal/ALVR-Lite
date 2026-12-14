ALVR Lite: fork do ALVR (base 21.0.0-dev14, commit `2945d90e`) otimizado para notebooks com GPU de
entrada, como GeForce MX350 + i7 de 11ª geração + Meta Quest 3.

**Pré-lançamento, ainda não testado em hardware real.** Compilado pelo GitHub Actions; os testes
automatizados passam, mas nada foi executado ainda numa MX350 nem num Quest 3.

## Novidades desta versão

- App do Quest: a tela inicial (antes de conectar ao PC) não liga mais mãos e controles ao mesmo
  tempo, o que fazia os dois aparecerem juntos e ficarem alternando.

## Arquivos

- `alvr_client_android.apk`: app para o Quest 3. Baixe pelo navegador do Quest (modo desenvolvedor
  ativo) e instale, ou pelo PC: `adb install -r alvr_client_android.apk`. Aparece em Biblioteca →
  Fontes desconhecidas. **Obrigatório:** o app do ALVR da loja (v20) não conecta neste servidor.
- `alvr_streamer_windows.zip`: servidor para o PC. Extraia numa pasta fixa e rode
  `ALVR Dashboard.exe`. Se o ALVR original estiver instalado, em Installation → Registered drivers
  remova o driver dele e clique em Register ALVR driver.

## Principais mudanças

- Codificação de vídeo na GPU integrada (Intel Quick Sync / AMD) quando a GPU principal não tem
  codificador (MX350), em vez da CPU, e fora do caminho crítico do frame.
- Correção do bitrate do Quick Sync acima de ~65 Mbps; quadros de tamanho mais estável.
- Perfis Ultra Performance / Performance / Balanced / Quality / Custom (Settings → Presets).
- Painel Live monitor (Statistics): FPS, 1% low, latências, perda de frames, temperaturas, VRAM.
- Governador térmico, predição dos controles configurável, menos travadas e menos uso de CPU.

Guia completo: `ALVR-LITE.md` no repositório. Após testar, confira no log se aparece
`CrossAdapter: ... hardware encoding on ...` (codificação na GPU integrada) ou
`VPL: using api version ...`.
