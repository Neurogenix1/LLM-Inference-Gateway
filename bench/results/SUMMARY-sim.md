# Stage 5a simulator benchmark

Generated: 2026-12-22 18:16:12 +03:30
Git: `f958d44-dirty` (commit `f958d44`)
Host: Microsoft Windows NT 10.0.28000.0; PowerShell 5.1.28000.3779
Raw directory: `bench/results/raw`
Measurement runs: 60 (4 modes x 5 rates x 3 seeds)
Calibration runs: 1

## Configuration

### Mock backend

- `SIM_PARALLEL=4`; `KV_POOL_TOKENS=8192`
- `SIM_PREFILL_TPS=1500`; `SIM_DECODE_TPS=76.6,58.9,39.48,38.44`
- `SIM_DECODE_TPS` is indexed by active stream count. Counts beyond the list hold the last entry (38.44 tok/s per stream).
- Prompt tokens are whitespace-separated words. The mock reserves prompt tokens at start and one additional token per generated token, freeing the lease on completion or cancel.
- The mock does not preempt: a prompt that does not fit at start returns HTTP 500 `kv_pool_exhausted`, and a mid-stream growth failure aborts the stream. Real vLLM-style servers preempt instead of failing.

### Gateway

- `MAX_CONCURRENT=4`; `MAX_QUEUE=64`; `QUEUE_WAIT_TIMEOUT_MS=30000`
- `ALLOW_APPROX_TOKENIZER=1`; `BACKEND_CONTEXT_TOKENS=0`; `DEFAULT_MAX_OUTPUT_TOKENS=2048`; `MAX_OUTPUT_TOKENS=2048`.
- `direct`: loadgen -> mock, no gateway.
- `slots-only`: gateway `TOKEN_BUDGET=0`, `SCHEDULER_AGING_MS=0`; slot capacity is the only admission limit.
- `hybrid-fifo`: gateway `TOKEN_BUDGET=8192`, `SCHEDULER_AGING_MS=0` (strict FIFO).
- `hybrid-aging`: gateway `TOKEN_BUDGET=8192`, `SCHEDULER_AGING_MS=2000`.

### Load generator

- Open-loop Poisson arrivals; mix `small=0.8,large=0.2`.
- small: 200 prompt tokens, `max_tokens=150`; large: 2500 prompt tokens, `max_tokens=800`.
- Every prompt starts with a unique three-letter token and is built from three-letter words each followed by one space, so chars/4 equals the mock word count.
- Arrival duration: 60 s per run; client timeout: 120 s; seeds: 1, 2, 3.

### Calibration and rate ladder

- Calibration: direct mode, rate 1 req/s, duration 20 s, seed 1.
- Estimated capacity: 0.4822 successful requests/s (successful requests / loadgen wall time).

| factor | offered rate (req/s) |
| --- | --- |
| 0.5 | 0.2411 |
| 0.8 | 0.3857 |
| 1 | 0.4822 |
| 1.3 | 0.6268 |
| 1.7 | 0.8197 |

## Results

Cells are `mean [min - max]` over the seeds for each mode and offered rate. Latency cells include only successful requests; `-` means no successful request produced that statistic. Rates and percentages are shown in percent, goodput in completion tokens/s of successful requests, and wall time in seconds.

### Outcomes and throughput

| mode | offered req/s | factor | success % | explicit reject % | failure % | goodput tok/s | wall s | kv peak | kv failures |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.2411 | 0.50 | 91.57 [80.95 - 100.00] | 0.00 [0.00 - 0.00] | 8.43 [0.00 - 19.05] | 53.33 [40.19 - 69.00] | 69.33 [63.45 - 74.64] | 5281.67 [1107.00 - 8192.00] | 1.67 [0.00 - 4.00] |
| direct | 0.3857 | 0.80 | 94.31 [87.10 - 100.00] | 0.00 [0.00 - 0.00] | 5.69 [0.00 - 12.90] | 74.39 [56.13 - 93.02] | 66.31 [61.47 - 72.96] | 5041.33 [1212.00 - 7041.00] | 1.67 [0.00 - 4.00] |
| direct | 0.4822 | 1.00 | 94.10 [89.19 - 100.00] | 0.00 [0.00 - 0.00] | 5.90 [0.00 - 10.81] | 84.13 [65.38 - 102.19] | 75.48 [73.88 - 78.39] | 6291.33 [3575.00 - 8192.00] | 2.00 [0.00 - 4.00] |
| direct | 0.6268 | 1.30 | 91.05 [86.96 - 97.30] | 0.00 [0.00 - 0.00] | 8.95 [2.70 - 13.04] | 96.10 [84.83 - 107.37] | 80.71 [77.00 - 86.15] | 7171.00 [6180.00 - 8192.00] | 3.67 [1.00 - 6.00] |
| direct | 0.8197 | 1.70 | 89.43 [87.04 - 93.75] | 0.00 [0.00 - 0.00] | 10.57 [6.25 - 12.96] | 104.20 [96.90 - 112.17] | 93.71 [84.03 - 105.26] | 7305.33 [6617.00 - 8192.00] | 5.33 [3.00 - 7.00] |
| slots-only | 0.2411 | 0.50 | 94.74 [90.48 - 100.00] | 0.00 [0.00 - 0.00] | 5.26 [0.00 - 9.52] | 56.38 [40.19 - 78.68] | 67.78 [63.45 - 70.63] | 4838.67 [1102.00 - 6874.00] | 1.00 [0.00 - 2.00] |
| slots-only | 0.3857 | 0.80 | 94.31 [87.10 - 100.00] | 0.00 [0.00 - 0.00] | 5.69 [0.00 - 12.90] | 74.29 [56.13 - 92.35] | 66.34 [61.47 - 72.58] | 5038.33 [1217.00 - 7025.00] | 1.67 [0.00 - 4.00] |
| slots-only | 0.4822 | 1.00 | 94.10 [89.19 - 100.00] | 0.00 [0.00 - 0.00] | 5.90 [0.00 - 10.81] | 82.60 [64.89 - 101.13] | 76.90 [74.66 - 81.30] | 6288.67 [3572.00 - 8192.00] | 2.00 [0.00 - 4.00] |
| slots-only | 0.6268 | 1.30 | 90.12 [86.11 - 97.30] | 0.00 [0.00 - 0.00] | 9.88 [2.70 - 13.89] | 95.44 [83.78 - 105.51] | 80.79 [74.71 - 87.67] | 7181.33 [6218.00 - 8192.00] | 4.00 [1.00 - 6.00] |
| slots-only | 0.8197 | 1.70 | 89.43 [87.04 - 93.75] | 0.00 [0.00 - 0.00] | 10.57 [6.25 - 12.96] | 101.91 [93.10 - 110.18] | 95.99 [84.92 - 109.56] | 7309.67 [6621.00 - 8192.00] | 5.33 [3.00 - 7.00] |
| hybrid-fifo | 0.2411 | 0.50 | 100.00 [100.00 - 100.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 56.17 [39.90 - 77.32] | 79.97 [63.92 - 91.18] | 4759.67 [1135.00 - 6765.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.3857 | 0.80 | 98.92 [96.77 - 100.00] | 1.08 [0.00 - 3.23] | 0.00 [0.00 - 0.00] | 72.70 [56.11 - 90.19] | 80.32 [61.48 - 93.14] | 4895.00 [1227.00 - 6965.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.4822 | 1.00 | 96.15 [91.89 - 100.00] | 3.85 [0.00 - 8.11] | 0.00 [0.00 - 0.00] | 77.68 [64.91 - 90.49] | 90.04 [74.71 - 99.46] | 5802.67 [3568.00 - 7136.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.6268 | 1.30 | 92.15 [84.78 - 100.00] | 7.85 [0.00 - 15.22] | 0.00 [0.00 - 0.00] | 87.66 [82.20 - 97.22] | 99.15 [91.24 - 105.94] | 6763.67 [6318.00 - 7101.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.8197 | 1.70 | 81.94 [66.67 - 97.92] | 18.06 [2.08 - 33.33] | 0.00 [0.00 - 0.00] | 96.31 [94.48 - 97.36] | 101.65 [95.52 - 109.02] | 6923.00 [6792.00 - 7101.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.2411 | 0.50 | 100.00 [100.00 - 100.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 55.90 [39.93 - 76.94] | 80.36 [63.86 - 91.63] | 4759.67 [1148.00 - 6755.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.3857 | 0.80 | 98.92 [96.77 - 100.00] | 1.08 [0.00 - 3.23] | 0.00 [0.00 - 0.00] | 72.80 [56.06 - 90.59] | 80.23 [61.54 - 92.72] | 4891.67 [1229.00 - 6955.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.4822 | 1.00 | 96.15 [91.89 - 100.00] | 3.85 [0.00 - 8.11] | 0.00 [0.00 - 0.00] | 77.64 [64.86 - 90.37] | 90.09 [74.77 - 99.59] | 5790.67 [3568.00 - 7112.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.6268 | 1.30 | 90.70 [80.43 - 100.00] | 9.30 [0.00 - 19.57] | 0.00 [0.00 - 0.00] | 85.09 [81.01 - 90.66] | 100.90 [92.58 - 105.87] | 6759.00 [6292.00 - 7116.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.8197 | 1.70 | 79.24 [64.81 - 95.83] | 20.76 [4.17 - 35.19] | 0.00 [0.00 - 0.00] | 94.29 [90.89 - 96.14] | 99.42 [95.17 - 103.97] | 6973.00 [6882.00 - 7111.00] | 0.00 [0.00 - 0.00] |

### Small class latency (successful requests, ms)

| mode | offered req/s | total p50 | total p95 | total p99 | TTFT p50 | TTFT p95 | TTFT p99 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.2411 | 4291.5 [3865.5 - 5038.7] | 6108.9 [5052.6 - 7632.8] | 6108.9 [5052.6 - 7632.8] | 146.3 [144.8 - 147.5] | 1302.5 [152.5 - 2973.2] | 1302.5 [152.5 - 2973.2] |
| direct | 0.3857 | 4739.9 [4219.1 - 5015.0] | 7332.7 [5068.6 - 10903.1] | 8404.8 [5107.2 - 11161.1] | 149.5 [149.3 - 149.7] | 2431.3 [153.9 - 5983.3] | 3850.7 [1340.5 - 6197.6] |
| direct | 0.4822 | 6037.0 [4773.2 - 7887.7] | 8965.2 [5624.7 - 12880.0] | 9902.8 [6062.5 - 13131.8] | 1186.3 [144.9 - 2933.5] | 4174.5 [1035.3 - 8007.3] | 5369.1 [2310.7 - 8253.6] |
| direct | 0.6268 | 9494.3 [4963.7 - 11827.2] | 13972.9 [6803.4 - 17718.2] | 15079.5 [7894.5 - 19233.5] | 4761.7 [148.8 - 7150.1] | 9139.7 [1929.3 - 12803.9] | 10231.6 [3148.1 - 14285.4] |
| direct | 0.8197 | 16222.1 [7179.8 - 20953.6] | 24821.6 [13744.1 - 31254.2] | 26524.6 [16104.1 - 32692.5] | 11276.1 [2279.9 - 15963.0] | 19893.4 [8827.4 - 26350.8] | 21691.9 [11168.4 - 28005.6] |
| slots-only | 0.2411 | 4273.7 [3852.4 - 5108.4] | 6351.6 [5103.6 - 7952.6] | 6351.6 [5103.6 - 7952.6] | 149.6 [147.9 - 150.7] | 1377.2 [166.4 - 2986.7] | 1377.2 [166.4 - 2986.7] |
| slots-only | 0.3857 | 4768.4 [4086.9 - 5117.5] | 7438.8 [4850.3 - 11032.5] | 8433.8 [4916.9 - 11366.6] | 150.5 [148.9 - 152.4] | 2576.8 [183.7 - 6081.8] | 3915.4 [1294.7 - 6417.2] |
| slots-only | 0.4822 | 6209.9 [4943.7 - 8119.6] | 9350.4 [5986.8 - 13364.1] | 10264.9 [6301.7 - 13842.8] | 1283.9 [147.3 - 3147.2] | 4397.9 [1206.8 - 8283.0] | 5636.5 [2370.4 - 8849.5] |
| slots-only | 0.6268 | 10539.5 [5159.6 - 13522.4] | 14761.5 [7091.5 - 19055.3] | 16277.7 [8340.7 - 20567.1] | 5610.8 [149.5 - 8622.4] | 9781.3 [2060.3 - 14182.4] | 11325.1 [3367.7 - 15581.3] |
| slots-only | 0.8197 | 16584.6 [7586.7 - 21125.3] | 27063.6 [14669.6 - 33740.7] | 28407.7 [17076.0 - 34179.3] | 11638.5 [2634.7 - 16178.1] | 22060.8 [9598.6 - 28741.5] | 23445.8 [12091.1 - 29212.0] |
| hybrid-fifo | 0.2411 | 4702.6 [4178.8 - 5145.5] | 12687.5 [5149.3 - 19178.0] | 12687.5 [5149.3 - 19178.0] | 146.5 [143.8 - 149.9] | 7725.2 [170.2 - 14201.3] | 7725.2 [170.2 - 14201.3] |
| hybrid-fifo | 0.3857 | 12541.2 [4785.8 - 27632.0] | 20505.5 [5135.4 - 33420.8] | 20836.7 [5226.6 - 33866.0] | 7651.8 [145.9 - 22658.1] | 15558.6 [153.8 - 28564.4] | 16273.0 [1630.3 - 28807.4] |
| hybrid-fifo | 0.4822 | 14265.5 [4852.3 - 29747.1] | 24212.8 [5945.1 - 34550.9] | 25089.6 [6267.8 - 34915.6] | 9338.3 [144.3 - 24706.3] | 19295.8 [1169.8 - 29526.6] | 20472.9 [2399.5 - 29885.3] |
| hybrid-fifo | 0.6268 | 20563.1 [5030.7 - 30915.7] | 25019.3 [6534.6 - 34353.8] | 25827.0 [8232.1 - 34642.7] | 15713.2 [147.0 - 26266.7] | 20256.6 [1878.3 - 29536.0] | 20961.5 [3277.1 - 30017.1] |
| hybrid-fifo | 0.8197 | 22746.3 [6371.9 - 33315.9] | 31062.0 [23513.9 - 35089.3] | 34798.7 [34589.0 - 35168.9] | 17977.1 [1712.1 - 28316.1] | 26168.1 [18446.6 - 30136.4] | 29894.6 [29556.6 - 30138.2] |
| hybrid-aging | 0.2411 | 4723.6 [4185.4 - 5181.7] | 12924.9 [5145.9 - 19459.6] | 12924.9 [5145.9 - 19459.6] | 149.5 [146.6 - 151.2] | 7947.8 [156.3 - 14493.6] | 7947.8 [156.3 - 14493.6] |
| hybrid-aging | 0.3857 | 12483.5 [4828.5 - 27421.5] | 20407.9 [5162.4 - 32985.7] | 20863.3 [5256.2 - 33702.3] | 7550.5 [146.5 - 22347.5] | 15452.7 [151.6 - 28171.1] | 16305.2 [1594.2 - 28715.2] |
| hybrid-aging | 0.4822 | 14328.7 [4798.2 - 30066.6] | 24172.6 [5380.0 - 34850.4] | 25062.6 [6047.5 - 34907.3] | 9424.2 [141.6 - 24996.2] | 19397.5 [1185.8 - 29819.9] | 20356.4 [2043.2 - 29893.5] |
| hybrid-aging | 0.6268 | 20900.9 [5124.9 - 31755.8] | 25365.4 [7083.3 - 34575.5] | 25911.8 [8225.6 - 34873.0] | 15946.3 [151.4 - 26801.8] | 20310.7 [2011.6 - 29546.0] | 20912.8 [3324.4 - 29804.8] |
| hybrid-aging | 0.8197 | 23558.2 [7644.2 - 33305.7] | 31672.2 [24793.9 - 35162.8] | 34935.9 [34520.2 - 35184.9] | 18524.4 [2587.1 - 28308.4] | 26652.6 [19800.3 - 30100.5] | 29940.8 [29570.5 - 30163.1] |

### Large class latency (successful requests, ms)

| mode | offered req/s | total p50 | total p95 | total p99 | TTFT p50 | TTFT p95 | TTFT p99 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.2411 | 24330.4 [23109.5 - 25551.2] | 25340.1 [23736.5 - 26943.7] | 25340.1 [23736.5 - 26943.7] | 1671.2 [1670.5 - 1671.9] | 1682.6 [1682.5 - 1682.7] | 1682.6 [1682.5 - 1682.7] |
| direct | 0.3857 | 27433.1 [27069.3 - 27796.9] | 28075.5 [28064.4 - 28086.7] | 28075.5 [28064.4 - 28086.7] | 1681.0 [1677.7 - 1684.3] | 1682.9 [1680.4 - 1685.3] | 1682.9 [1680.4 - 1685.3] |
| direct | 0.4822 | 25021.7 [19079.6 - 28185.1] | 26070.1 [19079.6 - 30219.7] | 26070.1 [19079.6 - 30219.7] | 1683.3 [1679.8 - 1686.0] | 3287.0 [1679.8 - 5668.7] | 3287.0 [1679.8 - 5668.7] |
| direct | 0.6268 | 27153.0 [20622.6 - 32443.9] | 32534.6 [27067.1 - 36128.5] | 32534.6 [27067.1 - 36128.5] | 4198.6 [1670.8 - 8746.2] | 9044.5 [3807.4 - 14175.9] | 9044.5 [3807.4 - 14175.9] |
| direct | 0.8197 | 37360.5 [28247.0 - 42690.3] | 43407.7 [31052.4 - 50748.3] | 43407.7 [31052.4 - 50748.3] | 12274.3 [5744.3 - 16178.8] | 21419.2 [9868.4 - 27786.8] | 21419.2 [9868.4 - 27786.8] |
| slots-only | 0.2411 | 24750.7 [23851.1 - 25650.3] | 25793.3 [24601.2 - 26985.3] | 25793.3 [24601.2 - 26985.3] | 1675.3 [1672.1 - 1678.4] | 1690.3 [1683.6 - 1697.1] | 1690.3 [1683.6 - 1697.1] |
| slots-only | 0.3857 | 27485.3 [27086.7 - 27883.9] | 28241.6 [28236.3 - 28246.9] | 28241.6 [28236.3 - 28246.9] | 1692.5 [1684.0 - 1701.0] | 1694.3 [1686.2 - 1702.4] | 1694.3 [1686.2 - 1702.4] |
| slots-only | 0.4822 | 25492.3 [19635.2 - 28465.2] | 26239.3 [19635.2 - 29652.9] | 26239.3 [19635.2 - 29652.9] | 1680.1 [1677.3 - 1684.9] | 3360.5 [1677.3 - 5606.6] | 3360.5 [1677.3 - 5606.6] |
| slots-only | 0.6268 | 28172.5 [21599.1 - 33967.5] | 35002.2 [28256.1 - 39064.6] | 35002.2 [28256.1 - 39064.6] | 4602.8 [1679.2 - 9663.9] | 10602.8 [3983.2 - 15502.9] | 10602.8 [3983.2 - 15502.9] |
| slots-only | 0.8197 | 38532.6 [29134.6 - 44915.9] | 45827.1 [32556.5 - 52515.3] | 45827.1 [32556.5 - 52515.3] | 12983.5 [5968.7 - 18032.0] | 23459.4 [10822.5 - 30941.8] | 23459.4 [10822.5 - 30941.8] |
| hybrid-fifo | 0.2411 | 27790.4 [27618.7 - 27962.2] | 36646.5 [30311.8 - 42981.2] | 36646.5 [30311.8 - 42981.2] | 1684.4 [1675.0 - 1693.7] | 15855.3 [14116.6 - 17594.1] | 15855.3 [14116.6 - 17594.1] |
| hybrid-fifo | 0.3857 | 31468.4 [27478.7 - 35458.0] | 51217.5 [46962.9 - 55472.2] | 51217.5 [46962.9 - 55472.2] | 5899.1 [1673.0 - 10125.1] | 24658.6 [20791.0 - 28526.1] | 24658.6 [20791.0 - 28526.1] |
| hybrid-fifo | 0.4822 | 33544.4 [19604.6 - 41271.6] | 41598.6 [19604.6 - 56458.5] | 41598.6 [19604.6 - 56458.5] | 10403.2 [1683.4 - 15495.4] | 19521.5 [1683.4 - 29521.1] | 19521.5 [1683.4 - 29521.1] |
| hybrid-fifo | 0.6268 | 39347.6 [28441.8 - 48153.1] | 45027.8 [31229.8 - 52684.0] | 45027.8 [31229.8 - 52684.0] | 14038.1 [3615.2 - 21925.2] | 23590.4 [10717.2 - 31387.0] | 23590.4 [10717.2 - 31387.0] |
| hybrid-fifo | 0.8197 | 46636.5 [41088.3 - 50254.5] | 54758.2 [51498.7 - 56803.1] | 54758.2 [51498.7 - 56803.1] | 20902.5 [15057.3 - 25309.8] | 31167.6 [31026.4 - 31355.6] | 31167.6 [31026.4 - 31355.6] |
| hybrid-aging | 0.2411 | 28126.1 [28101.6 - 28150.5] | 37342.0 [31089.7 - 43594.3] | 37342.0 [31089.7 - 43594.3] | 1685.6 [1685.4 - 1685.8] | 16185.1 [14511.0 - 17859.2] | 16185.1 [14511.0 - 17859.2] |
| hybrid-aging | 0.3857 | 31470.5 [27720.5 - 35220.5] | 51037.8 [47024.7 - 55050.9] | 51037.8 [47024.7 - 55050.9] | 5921.5 [1677.2 - 10165.9] | 24524.9 [20849.5 - 28200.4] | 24524.9 [20849.5 - 28200.4] |
| hybrid-aging | 0.4822 | 33657.6 [19656.0 - 41214.5] | 41684.3 [19656.0 - 56802.2] | 41684.3 [19656.0 - 56802.2] | 10412.6 [1673.0 - 15366.7] | 19586.9 [1673.0 - 29872.8] | 19586.9 [1673.0 - 29872.8] |
| hybrid-aging | 0.6268 | 40418.5 [28919.4 - 48223.7] | 46816.5 [32576.8 - 55287.2] | 46816.5 [32576.8 - 55287.2] | 14663.4 [3915.8 - 21873.9] | 24977.5 [12092.8 - 31522.8] | 24977.5 [12092.8 - 31522.8] |
| hybrid-aging | 0.8197 | 44234.5 [32286.9 - 51816.0] | 52613.5 [43349.2 - 57613.4] | 52613.5 [43349.2 - 57613.4] | 18529.8 [6022.5 - 27305.5] | 28529.7 [22836.3 - 31399.5] | 28529.7 [22836.3 - 31399.5] |

### Gateway scheduler metrics

| mode | offered req/s | rejected | queue timeouts | skipped ahead | aged barriers | admission wait max ms | completed | cancelled | upstream errors | timeouts | usage missing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| slots-only | 0.2411 | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 2.00 [0.00 - 3.00] | 1882.3 [0.0 - 2834.0] | 17.00 [15.00 - 19.00] | 0.00 [0.00 - 0.00] | 1.00 [0.00 - 2.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| slots-only | 0.3857 | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 6.00 [1.00 - 10.00] | 3760.7 [1139.0 - 6262.0] | 24.33 [23.00 - 27.00] | 0.00 [0.00 - 0.00] | 1.67 [0.00 - 4.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| slots-only | 0.4822 | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 14.67 [2.00 - 24.00] | 5491.7 [2226.0 - 8698.0] | 29.33 [27.00 - 33.00] | 0.00 [0.00 - 0.00] | 2.00 [0.00 - 4.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| slots-only | 0.6268 | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 27.67 [13.00 - 42.00] | 11728.7 [3223.0 - 16234.0] | 35.67 [31.00 - 40.00] | 0.00 [0.00 - 0.00] | 4.00 [1.00 - 6.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| slots-only | 0.8197 | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 44.00 [40.00 - 50.00] | 23568.3 [11940.0 - 29495.0] | 44.67 [42.00 - 47.00] | 0.00 [0.00 - 0.00] | 5.33 [3.00 - 7.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.2411 | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 3.00 [0.00 - 6.00] | 9451.3 [0.0 - 15914.0] | 18.00 [16.00 - 21.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.3857 | 0.00 [0.00 - 0.00] | 0.33 [0.00 - 1.00] | 0.00 [0.00 - 0.00] | 10.33 [1.00 - 20.00] | 16409.0 [1484.0 - 28632.0] | 25.67 [23.00 - 30.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.4822 | 0.00 [0.00 - 0.00] | 1.33 [0.00 - 3.00] | 0.00 [0.00 - 0.00] | 14.00 [2.00 - 27.00] | 20326.7 [2249.0 - 29748.0] | 30.00 [28.00 - 34.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.6268 | 0.00 [0.00 - 0.00] | 3.33 [0.00 - 7.00] | 0.00 [0.00 - 0.00] | 24.33 [13.00 - 36.00] | 22869.0 [9030.0 - 29874.0] | 36.33 [33.00 - 39.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-fifo | 0.8197 | 0.00 [0.00 - 0.00] | 9.33 [1.00 - 18.00] | 0.00 [0.00 - 0.00] | 37.00 [33.00 - 43.00] | 29760.0 [29450.0 - 29982.0] | 40.67 [36.00 - 47.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.2411 | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 1.67 [0.00 - 4.00] | 9670.3 [0.0 - 16181.0] | 18.00 [16.00 - 21.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.3857 | 0.00 [0.00 - 0.00] | 0.33 [0.00 - 1.00] | 0.00 [0.00 - 0.00] | 8.33 [0.00 - 17.00] | 16401.0 [1454.0 - 28577.0] | 25.67 [23.00 - 30.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.4822 | 0.00 [0.00 - 0.00] | 1.33 [0.00 - 3.00] | 0.00 [0.00 - 0.00] | 11.33 [0.00 - 24.00] | 20212.3 [1901.0 - 29754.0] | 30.00 [28.00 - 34.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.6268 | 0.00 [0.00 - 0.00] | 4.00 [0.00 - 9.00] | 0.00 [0.00 - 0.00] | 18.33 [1.00 - 34.00] | 23300.7 [10420.0 - 29814.0] | 35.67 [33.00 - 37.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |
| hybrid-aging | 0.8197 | 0.00 [0.00 - 0.00] | 10.67 [2.00 - 19.00] | 0.00 [0.00 - 0.00] | 30.67 [19.00 - 41.00] | 29784.0 [29411.0 - 29998.0] | 39.33 [35.00 - 46.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] | 0.00 [0.00 - 0.00] |

### Error codes (sum over seeds)

`count` is the total over all seeds; `runs` is the number of seeds in which the code appeared; `mean rate %` is the mean per-run share of class requests (including zero-count seeds).

| mode | offered req/s | class | outcome | error_code | count | runs | mean rate % |
| --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.2411 | large | failure | `kv_pool_exhausted` | 2 | 2/3 | 16.67 |
| direct | 0.2411 | large | failure | `stream_abort` | 1 | 1/3 | 5.56 |
| direct | 0.2411 | small | failure | `kv_pool_exhausted` | 1 | 1/3 | 2.22 |
| direct | 0.2411 | small | failure | `stream_abort` | 1 | 1/3 | 2.22 |
| direct | 0.3857 | large | failure | `kv_pool_exhausted` | 5 | 2/3 | 27.38 |
| direct | 0.4822 | large | failure | `kv_pool_exhausted` | 5 | 2/3 | 22.22 |
| direct | 0.4822 | large | failure | `stream_abort` | 1 | 1/3 | 5.56 |
| direct | 0.6268 | large | failure | `kv_pool_exhausted` | 9 | 3/3 | 37.63 |
| direct | 0.6268 | large | failure | `stream_abort` | 2 | 1/3 | 8.33 |
| direct | 0.8197 | large | failure | `kv_pool_exhausted` | 14 | 3/3 | 47.22 |
| direct | 0.8197 | large | failure | `stream_abort` | 2 | 1/3 | 5.56 |
| slots-only | 0.2411 | large | failure | `kv_pool_exhausted` | 3 | 2/3 | 22.22 |
| slots-only | 0.3857 | large | failure | `kv_pool_exhausted` | 5 | 2/3 | 27.38 |
| slots-only | 0.4822 | large | failure | `kv_pool_exhausted` | 5 | 2/3 | 22.22 |
| slots-only | 0.4822 | large | failure | `stream_abort` | 1 | 1/3 | 5.56 |
| slots-only | 0.6268 | large | failure | `kv_pool_exhausted` | 10 | 3/3 | 41.79 |
| slots-only | 0.6268 | large | failure | `stream_abort` | 1 | 1/3 | 4.17 |
| slots-only | 0.6268 | small | failure | `stream_abort` | 1 | 1/3 | 1.19 |
| slots-only | 0.8197 | large | failure | `kv_pool_exhausted` | 13 | 3/3 | 44.44 |
| slots-only | 0.8197 | large | failure | `stream_abort` | 3 | 1/3 | 8.33 |
| hybrid-fifo | 0.3857 | large | explicit_reject | `queue_wait_timeout` | 1 | 1/3 | 4.76 |
| hybrid-fifo | 0.4822 | large | explicit_reject | `queue_wait_timeout` | 3 | 2/3 | 13.89 |
| hybrid-fifo | 0.4822 | small | explicit_reject | `queue_wait_timeout` | 1 | 1/3 | 1.15 |
| hybrid-fifo | 0.6268 | large | explicit_reject | `queue_wait_timeout` | 7 | 2/3 | 23.48 |
| hybrid-fifo | 0.6268 | small | explicit_reject | `queue_wait_timeout` | 3 | 2/3 | 3.10 |
| hybrid-fifo | 0.8197 | large | explicit_reject | `queue_wait_timeout` | 13 | 3/3 | 38.89 |
| hybrid-fifo | 0.8197 | small | explicit_reject | `queue_wait_timeout` | 15 | 2/3 | 12.30 |
| hybrid-aging | 0.3857 | large | explicit_reject | `queue_wait_timeout` | 1 | 1/3 | 4.76 |
| hybrid-aging | 0.4822 | large | explicit_reject | `queue_wait_timeout` | 3 | 2/3 | 13.89 |
| hybrid-aging | 0.4822 | small | explicit_reject | `queue_wait_timeout` | 1 | 1/3 | 1.15 |
| hybrid-aging | 0.6268 | large | explicit_reject | `queue_wait_timeout` | 7 | 2/3 | 23.48 |
| hybrid-aging | 0.6268 | small | explicit_reject | `queue_wait_timeout` | 5 | 2/3 | 5.00 |
| hybrid-aging | 0.8197 | large | explicit_reject | `queue_wait_timeout` | 14 | 3/3 | 44.44 |
| hybrid-aging | 0.8197 | small | explicit_reject | `queue_wait_timeout` | 18 | 2/3 | 14.95 |

## Consistency checks

- Runs with nonzero post-run mock `current`, mock `kv_used`, gateway `in_flight`, gateway `queued`, or gateway `tokens_reserved`: 0.
- Runs with gateway `usage_missing_total > 0`: 0.
- Runs with client-side failure codes (client_timeout, stream_abort, incomplete_stream, sse_parse_error, sse_decode_error, sse_line_too_long, connect_error, request_error, request_build_failed, task_failed): 7.

| mode | offered req/s | seed | client failure codes |
| --- | --- | --- | --- |
| direct | 0.2411 | 3 | stream_abort |
| direct | 0.4822 | 1 | stream_abort |
| direct | 0.6268 | 1 | stream_abort |
| direct | 0.8197 | 1 | stream_abort |
| slots-only | 0.4822 | 1 | stream_abort |
| slots-only | 0.6268 | 1 | stream_abort |
| slots-only | 0.8197 | 1 | stream_abort |

## Anomalies

- Outcomes over all measurement runs: 1980 requests, 1803 successes, 92 explicit rejections, 85 failures.
- Failure error codes: kv_pool_exhausted (72), stream_abort (13). Modes with failures: direct, slots-only.
- Explicit-reject error codes: queue_wait_timeout (92). Modes with explicit rejections: hybrid-aging, hybrid-fifo.
- Mock KV failures: 85 total across 24 of 60 runs; mock `kv_peak` reached the configured pool limit in 7 runs.
- Gateway scheduler totals over 45 gateway runs: rejected_total=0, queue_timeout_total=92, skipped_ahead_total=0, aged_barrier_total=760, completed_total=1351, cancelled_total=0, upstream_error_total=42, timeout_total=0, usage_missing_total=0.
- Runs with nonzero `skipped_ahead_total`: 0 of 45; runs with nonzero `aged_barrier_total`: 40 of 45.
- Client-side failure codes observed: stream_abort in 7 runs. No other client-side failure codes were recorded.
- Post-run gauges settled (zero mock `current`/`kv_used` and gateway `in_flight`/`queued`/`tokens_reserved`) in 60 of 60 runs; `usage_missing_total` was zero in 60 of 60 runs.

## Notes

- Each measurement starts a fresh mock backend (and gateway when applicable), runs one loadgen process, captures `/stats` and `/metrics`, and stops the processes. Raw per-run files are under the raw directory.
- `success` requires HTTP 2xx, normal `[DONE]`, and a usage chunk. `explicit_reject` is HTTP 413, 429, or 503. `failure` is any other non-2xx, stream abort/error, incomplete stream, or client timeout.
- Latency percentiles use nearest-rank on sorted successful requests. `total_ms` is send to response stream EOF; `ttft_ms` is send to the first non-empty content or reasoning delta.
- Goodput is the sum of successful-request completion tokens divided by the loadgen wall window, which runs from run start to the last completion. Per-class rows in the raw loadgen markdown use the same overall wall window.
- The summary reports facts only; it does not rank modes or claim causal explanations.
