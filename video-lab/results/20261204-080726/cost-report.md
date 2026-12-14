# Cost model (D:\Project\halocom-bot\video-lab\results\20261204-080726)

Per video: 5.0 min raw, 62 s output, 2 renders, 2 QA rounds. Reference server hetzner_ccx33: $0.0312 per vCPU-hour at 70% use.

## CPU-seconds per video

| Step | CPU-s | $ on ref server |
|---|---:|---:|
| normalize | 543 | 0.0047 |
| audio_extract_silence | 3 | 0.0000 |
| frames_512 | 102 | 0.0009 |
| audio_mix | 4 | 0.0000 |
| render_draft_540p | 42 | 0.0004 |
| render_final | 209 | 0.0018 |
| remotion_render_both | 1494 | 0.0129 |
| asr_small/cpu/int8 | 435 | 0.0038 |
| asr_medium/cpu/int8 | 948 | 0.0082 |
| asr_large-v3-turbo/cpu/int8 | 575 | 0.0050 |
| asr_large-v3-turbo+vad/cpu/int8 | 542 | 0.0047 |
| asr_large-v3-turbo+vad+prompt/cpu/int8 | 530 | 0.0046 |

## ASR per video

| Option | USD |
|---|---:|
| api_elevenlabs_scribe | 0.0167 |
| self_cpu_small/cpu/int8 | 0.0038 |
| self_cpu_medium/cpu/int8 | 0.0082 |
| self_cpu_large-v3-turbo/cpu/int8 | 0.0050 |
| self_cpu_large-v3-turbo+vad/cpu/int8 | 0.0047 |
| self_cpu_large-v3-turbo+vad+prompt/cpu/int8 | 0.0046 |
| gpu_serverless_large-v3-turbo/cuda/float16 | 0.0062 |
| gpu_pod_4090_community_large-v3-turbo/cuda/float16_at70pct | 0.0013 |

## Render (draft + final) per video

| Option | USD |
|---|---:|
| api_shotstack_volume_plan | 0.1032 |
| api_shotstack_payg | 0.4129 |
| remotion_lambda_low | 0.0613 |
| remotion_lambda_high | 0.0819 |
| self_cpu_ffmpeg | 0.0022 |
| self_cpu_remotion | 0.0129 |

## LLM per video

| Step | tokens in/out | Opus | Sonnet | Haiku |
|---|---|---:|---:|---:|
| script | 607 / 3,232 | 0.0671 | 0.0335 | 0.0017 |
| take_scoring_vision | 64,378 / 2,264 | 0.3028 | 0.1514 | 0.0076 |
| edl | 7,109 / 6,608 | 0.1606 | 0.0803 | 0.0040 |
| qa_x2 | 20,174 / 7,530 | 0.2313 | 0.1156 | 0.0058 |

Storage (R2, 2 months, 1.13 GB): $0.0340

## Total per video (own-server rows assume the server is 70% busy; the volume table below includes the full monthly server price)

| Option | USD |
|---|---:|
| A_all_api (Scribe + Shotstack PAYG + opus-5.5) | 1.231 |
| B_api_asr + remotion_lambda mid + opus-5.5 | 0.890 |
| C_self_cpu (whisper large-v3-turbo+vad/cpu/int8 + ffmpeg) + opus-5.5 | 0.808 |
| D_api_asr + self ffmpeg + opus-5.5 | 0.820 |
| A_all_api (Scribe + Shotstack PAYG + sonnet-5.5) | 0.850 |
| B_api_asr + remotion_lambda mid + sonnet-5.5 | 0.509 |
| C_self_cpu (whisper large-v3-turbo+vad/cpu/int8 + ffmpeg) + sonnet-5.5 | 0.427 |
| D_api_asr + self ffmpeg + sonnet-5.5 | 0.439 |
| A_all_api (Scribe + Shotstack PAYG + haiku-5.5) | 0.488 |
| B_api_asr + remotion_lambda mid + haiku-5.5 | 0.147 |
| C_self_cpu (whisper large-v3-turbo+vad/cpu/int8 + ffmpeg) + haiku-5.5 | 0.066 |
| D_api_asr + self ffmpeg + haiku-5.5 | 0.077 |

## Monthly cost by volume (USD, servers rounded up to whole machines)

mix = Sonnet script, Haiku take scoring, Opus EDL, Sonnet QA

| Option | 100/month | 1,000/month | 6,000/month |
|---|---:|---:|---:|
| A_scribe+shotstack_payg+opus | 250 | 1,353 | 7,479 |
| B_scribe+remotion_lambda+opus | 314 | 1,091 | 5,431 |
| C_own_server_whisper+ffmpeg+opus | 207 | 923 | 4,902 |
| D_scribe+own_server_ffmpeg+opus | 209 | 940 | 5,002 |
| A_scribe+shotstack_payg+mix | 206 | 908 | 4,812 |
| B_scribe+remotion_lambda+mix | 269 | 647 | 2,765 |
| C_own_server_whisper+ffmpeg+mix | 163 | 479 | 2,235 |
| D_scribe+own_server_ffmpeg+mix | 164 | 495 | 2,335 |

## Turnaround per video on the 8 vCPU test box (wall seconds, sequential)

| Step | s |
|---|---:|
| normalize | 105 |
| audio_extract_silence | 4 |
| asr_large-v3-turbo+vad/cpu/int8 | 143 |
| frames | 24 |
| llm_vision | 25 |
| llm_edl | 54 |
| audio_mix | 4 |
| render_draft | 10 |
| llm_qa_x2 | 78 |
| render_final | 31 |
| total | 478 |

## Videos per month on one server (70% load)

| Server | $/month | ffmpeg only (API ASR) | + local Whisper |
|---|---:|---:|---:|
| hetzner_ccx33 | 127 | 16,309 | 10,187 |
| hetzner_ax42 | 107 | 32,618 | 20,375 |
| viettel_t2gen05 | 94 | 16,309 | 10,187 |
| aws_c7i_2xlarge | 261 | 16,309 | 10,187 |
| aws_c7g_2xlarge | 212 | 16,309 | 10,187 |

## Break-even (reference server, whole server dedicated to the step)

| Step | API $/video | Server $/month | Break-even videos/month | One server handles |
|---|---:|---:|---:|---:|
| asr | 0.0167 | 127 | 7,646 | 27,143 |
| render_vs_shotstack_payg | 0.4129 | 127 | 309 | 57,766 |
| render_vs_remotion_lambda_mid | 0.0716 | 127 | 1,780 | 57,766 |
