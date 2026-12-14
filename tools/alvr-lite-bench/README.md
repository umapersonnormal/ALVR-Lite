# alvr-lite-bench

Grava e compara execuções do ALVR original e do ALVR Lite no **seu** hardware, nas mesmas
condições. Funciona com os dois, porque ambos enviam as mesmas estatísticas por frame para o
dashboard. Requer só Python 3.8+; instale `psutil` (`pip install psutil`) para medir CPU e RAM.

## O que mede

| Métrica | Fonte |
|---|---|
| FPS do streamer (média, 1% low, 0,1% low, mínimo), picos (> 1,5× o intervalo) por minuto | Estatística por frame do ALVR |
| FPS do headset | Estatística por frame do ALVR |
| Frames exibidos por segundo (frames que o headset decodificou e confirmou) | Contagem de estatísticas por frame |
| Latência total e por etapa: jogo, compositor, codificação, rede, decodificação, fila do decodificador, compositor do headset, fila de vsync (média, p50, p95, p99, máx.) | Estatística por frame do ALVR |
| Bitrate | Estatística por frame do ALVR |
| Temperatura, uso, VRAM, consumo, clocks e throttling da GPU | `nvidia-smi` (1 Hz) ou telemetria do ALVR Lite |
| Uso, frequência e temperatura da CPU, RAM | `psutil`; temperatura no Windows via LibreHardwareMonitor (`--lhm`) |
| Perda de frames, pedidos de IDR, descartes no servidor, níveis do governador | Só ALVR Lite |

Não medido por esta ferramenta: **frames reprojetados no Quest**. Para isso use o
[OVR Metrics Tool](https://developer.oculus.com/downloads/package/ovr-metrics-tool/) no headset
(métricas "Stale Frames" e "App FPS") durante as mesmas sessões. Consumo de energia: a MX350
normalmente não informa `power.draw` (aparece como n/a); para o notebook inteiro, use um medidor de
tomada.

## Protocolo de teste

1. Mesmo jogo, mesma cena, mesma duração (5 min recomendados), mesma posição do roteador, notebook
   na tomada, mesmos gráficos no jogo. Espere o notebook esfriar (~10 min) entre execuções, ou
   alterne a ordem (original, Lite, Lite, original) para compensar o aquecimento.
2. Use as **mesmas configurações** nos dois (ex.: resolução 1280, 72 Hz, mesmo bitrate) para
   comparar o código. Depois, se quiser, compare também o ALVR original com as configurações padrão
   contra o Lite no perfil Ultra Performance.
3. Com o SteamVR, o ALVR e o jogo rodando e o headset conectado:

   ```bash
   python alvr_bench.py record --label original --duration 300 --warmup 30 --notes "Beat Saber, Expert, mapa X"
   # troque para o ALVR Lite, mesma cena
   python alvr_bench.py record --label lite --duration 300 --warmup 30 --notes "Beat Saber, Expert, mapa X"
   python alvr_bench.py compare runs/original-*/summary.json runs/lite-*/summary.json --output comparacao.md
   ```

   No Windows, para temperatura da CPU, rode o LibreHardwareMonitor como administrador e adicione
   `--lhm`.
4. Repita cada execução pelo menos 2 vezes. Diferenças menores que a variação entre execuções
   repetidas do mesmo programa não são ganhos reais.

Cada execução cria `runs/<label>-<data>/` com `frames.csv` (um frame por linha), `hardware.csv`
(1 Hz), `lite_telemetry.csv`, `summaries.csv` e `summary.json`.

## Autoteste

```bash
python test_alvr_bench.py
```

Sobe um servidor WebSocket local com eventos **sintéticos** e verifica gravação e comparação. Os
números do autoteste não são resultados de desempenho.
