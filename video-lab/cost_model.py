#!/usr/bin/env python3
"""Cost per finished video, from measured CPU-seconds and tokens in metrics.json.

Usage: python cost_model.py [results/<run>/metrics.json]   (default: results/LATEST)
Writes cost.json next to metrics.json and prints Markdown tables.
"""
import json
import os
import statistics
import sys

# ============================================================================
# ASSUMPTIONS -- edit these. Prices checked 2026-12-04; they change often.
# ============================================================================
VIDEO = {
    "raw_minutes": 5.0,        # footage the shop uploads per video (estimate, from PHUONG-AN-VIDEO.md)
    "output_seconds": None,    # None = use the measured output length of the benchmark render
    "draft_renders": 1,
    "final_renders": 1,
    "qa_rounds": 2,
    "final_preset": "medium",  # x264 preset used for the final render
    "storage_months": 2,       # raw + normalized kept this long (then deleted), final kept too
}
USD_PER_VND = 1 / 26000        # estimate
EUR_TO_USD = 1.08              # estimate
UTILISATION = 0.70             # share of a server's vCPU-hours that does useful work

# Self-hosted CPU servers (monthly flat price)
SERVERS = {
    "hetzner_ccx33": {"vcpu": 8, "usd_month": 117.99 * EUR_TO_USD,
                      "src": "https://www.hetzner.com/cloud/general-purpose/ (CCX33 8 dedicated vCPU/32GB, EUR 117.99 HEL1, excl. VAT)"},
    "hetzner_ax42": {"vcpu": 16, "usd_month": 99.0 * EUR_TO_USD,
                     "src": "https://www.hetzner.com/dedicated-rootserver/matrix-ax/ (AX42 Ryzen 7 PRO 8700GE 8C/16T, EUR 99 + EUR 49 setup)"},
    "viettel_t2gen05": {"vcpu": 8, "usd_month": 2_450_000 * USD_PER_VND,
                        "src": "https://www.whtop.com/plans/viettelidc.com.vn/147284 (Viettel IDC T2.Gen 05 8vCPU/16GB, 2.45M VND, third-party listing)"},
    "aws_c7i_2xlarge": {"vcpu": 8, "usd_month": 0.357 * 730,
                        "src": "https://calculator.holori.com/aws/ec2/c7i.2xlarge/us-east-1 ($0.357/h on-demand us-east-1)"},
    "aws_c7g_2xlarge": {"vcpu": 8, "usd_month": 0.29 * 730,
                        "src": "https://www.economize.cloud/resources/aws/pricing/ec2/c7g.2xlarge/ ($0.29/h; ARM, speed not measured here)"},
}
REFERENCE_SERVER = "hetzner_ccx33"   # used for break-even and "videos per month"
ASR_MODEL = "large-v3-turbo+vad/cpu/int8"  # local Whisper used in the totals (falls back to lowest WER)
VOLUMES = [100, 1000, 6000]            # videos/month scenarios from PHUONG-AN-VIDEO.md section 5.3

# GPU (for faster-whisper only; ffmpeg x264 rendering does not use the GPU)
GPU = {
    "runpod_4090_community_hr": 0.34, "runpod_4090_secure_hr": 0.89,
    "runpod_serverless_24gb_hr": 0.75, "runpod_serverless_4090_hr": 1.34,
    "serverless_overhead_s": 20.0,   # estimate: cold start / model load per job
    "src": "https://www.runpod.io/pricing (checked 2026-12-04)",
}

# External APIs
API = {
    "scribe_usd_per_audio_hour": 0.20,       # ElevenLabs Scribe v3 batch (given in brief)
    # https://shotstack.io/pricing/ (2026-12-04): PAYG $0.20/min, Pro $99=750 min ($0.132), Volume $499=10k min ($0.05).
    # The plan doc assumed $0.20-0.30; here low = Volume plan, high = PAYG.
    "shotstack_usd_per_min": (0.05, 0.20),
    "remotion_lambda_usd_per_min": (0.02, 0.03),  # https://remotion.dev/docs/lambda/cost-example
    "remotion_licence_per_render": 0.01,     # https://www.remotion.dev/docs/license/pricing (min $100/month, >3 people)
    "remotion_licence_min_month": 100.0,
    "r2_usd_per_gb_month": 0.015,            # https://developers.cloudflare.com/r2/pricing/
}
LLM_PRICES = {  # USD per million tokens (input, output) -- given in brief
    "opus-5.5": (4.0, 20.0), "sonnet-5.5": (2.0, 10.0), "haiku-5.5": (0.10, 0.50),
}
# ============================================================================


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def med(runs, key="cpu_s"):
    return statistics.median(r[key] for r in runs)


def vcpu_second_price(server, util=UTILISATION):
    s = SERVERS[server]
    return s["usd_month"] / (s["vcpu"] * 730 * 3600 * util)


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    if len(sys.argv) > 1:
        mpath = sys.argv[1]
    else:
        run = open(os.path.join(here, "results", "LATEST")).read().strip()
        mpath = os.path.join(here, "results", run, "metrics.json")
    M = load(mpath)
    S = M["steps"]
    raw_s_bench = S["synth"]["raw_total_s"]
    raw_s = VIDEO["raw_minutes"] * 60
    k_raw = raw_s / raw_s_bench
    out_s_bench = S["render_final"]["output_s"]
    out_s = VIDEO["output_seconds"] or out_s_bench
    k_out = out_s / out_s_bench

    # ---- CPU-seconds per video, per step (median of runs, scaled) ----
    cpu = {}
    cpu["normalize"] = med(S["normalize"]["runs"]) * k_raw
    cpu["audio_extract_silence"] = med(S["audio"]["runs"]) * k_raw
    cpu["frames_512"] = med(S["frames"]["variants"]["h512"]["runs"]) * k_raw
    cpu["audio_mix"] = med(S["audio_mix"]["runs"]) * k_out
    cpu["render_draft_540p"] = med(S["render_draft"]["runs"]) * k_out * VIDEO["draft_renders"]
    finals = S["render_final"]["presets"]
    cpu["render_final"] = med(finals[VIDEO["final_preset"]]["runs"]) * k_out * VIDEO["final_renders"]
    asr = {k: v for k, v in S["asr"]["models"].items() if v.get("done")}
    asr_cpu = {k: v["cpu_s_per_audio_min_median"] * VIDEO["raw_minutes"] for k, v in asr.items()}

    ref_price = vcpu_second_price(REFERENCE_SERVER)
    pipeline_no_asr = sum(cpu.values())

    # ---- LLM steps (actual tokens, scaled where it depends on footage length) ----
    def call(step):
        c = S.get(step, {}).get("call") or {}
        return c.get("input_tokens"), c.get("output_tokens")

    llm = {}
    i, o = call("llm_script")
    if i:
        llm["script"] = (i, o)
    i, o = call("llm_vision")
    if i:
        llm["take_scoring_vision"] = (i * k_raw, o)
    i, o = call("llm_edl")
    if i:
        llm["edl"] = (i * k_raw, o)  # transcript size grows with footage
    i, o = call("llm_qa")
    if i:
        llm["qa_x%d" % VIDEO["qa_rounds"]] = (i * VIDEO["qa_rounds"], o * VIDEO["qa_rounds"])
    llm_cost = {m: {k: (a * p[0] + b * p[1]) / 1e6 for k, (a, b) in llm.items()} for m, p in LLM_PRICES.items()}

    # ---- storage ----
    disk = S["disk"]["bytes"]
    gb = (disk["raw_footage"] * k_raw + disk["normalized"] * k_raw + disk["sample_final"] * k_out
          + disk["sample_draft"] * k_out) / 1e9
    storage = gb * API["r2_usd_per_gb_month"] * VIDEO["storage_months"]

    # ---- ASR options ----
    asr_api = API["scribe_usd_per_audio_hour"] * raw_s / 3600
    asr_opts = {"api_elevenlabs_scribe": asr_api}
    for k, c in asr_cpu.items():
        asr_opts[f"self_cpu_{k}"] = c * ref_price
    gpu = S.get("asr_gpu", {}).get("models", {})
    for k, v in gpu.items():
        if v.get("done"):
            per_min = statistics.median(r["transcribe_s"] / (r["audio_s"] / 60) for r in v["runs"])
            gsec = per_min * VIDEO["raw_minutes"]
            asr_opts[f"gpu_serverless_{k}"] = (gsec + GPU["serverless_overhead_s"]) * GPU["runpod_serverless_24gb_hr"] / 3600
            asr_opts[f"gpu_pod_4090_community_{k}_at70pct"] = gsec / UTILISATION * GPU["runpod_4090_community_hr"] / 3600

    # ---- Render options (draft + final) ----
    renders = VIDEO["draft_renders"] + VIDEO["final_renders"]
    out_min = out_s / 60
    render_opts = {
        "api_shotstack_volume_plan": API["shotstack_usd_per_min"][0] * out_min * renders,
        "api_shotstack_payg": API["shotstack_usd_per_min"][1] * out_min * renders,
        "remotion_lambda_low": (API["remotion_lambda_usd_per_min"][0] * out_min + API["remotion_licence_per_render"]) * renders,
        "remotion_lambda_high": (API["remotion_lambda_usd_per_min"][1] * out_min + API["remotion_licence_per_render"]) * renders,
        "self_cpu_ffmpeg": (cpu["render_draft_540p"] + cpu["render_final"] + cpu["audio_mix"]) * ref_price,
    }
    if S.get("remotion", {}).get("done"):
        r = S["remotion"]
        rc = med(r.get("runs_ok") or r["runs"]) * (out_s / r["output_s"]) * renders
        render_opts["self_cpu_remotion"] = rc * ref_price
        cpu["remotion_render_both"] = rc

    # ---- totals per option ----
    best_asr_key = ASR_MODEL if ASR_MODEL in asr else min(asr, key=lambda k: (asr[k]["wer_all"]["wer"], asr_cpu[k]))
    prep_cpu = cpu["normalize"] + cpu["audio_extract_silence"] + cpu["frames_512"]
    totals = {}
    for m in LLM_PRICES:
        l = sum(llm_cost[m].values())
        totals[f"A_all_api (Scribe + Shotstack PAYG + {m})"] = (
            asr_api + API["shotstack_usd_per_min"][1] * out_min * renders + prep_cpu * ref_price + l + storage)
        totals[f"B_api_asr + remotion_lambda mid + {m}"] = (
            asr_api + (sum(API["remotion_lambda_usd_per_min"]) / 2 * out_min + API["remotion_licence_per_render"]) * renders
            + prep_cpu * ref_price + l + storage)
        totals[f"C_self_cpu (whisper {best_asr_key} + ffmpeg) + {m}"] = (
            (asr_cpu[best_asr_key] + pipeline_no_asr) * ref_price + l + storage)
        totals[f"D_api_asr + self ffmpeg + {m}"] = (asr_api + pipeline_no_asr * ref_price + l + storage)

    # ---- capacity of one server ----
    capacity = {}
    for name, s in SERVERS.items():
        budget = s["vcpu"] * 730 * 3600 * UTILISATION
        capacity[name] = {
            "vcpu_s_per_month_at_util": round(budget),
            "videos_month_ffmpeg_only_api_asr": int(budget / pipeline_no_asr),
            "videos_month_with_local_asr": int(budget / (pipeline_no_asr + asr_cpu[best_asr_key])),
            "usd_per_video_at_full_load_ffmpeg_only": round(s["usd_month"] / (budget / pipeline_no_asr), 4),
        }

    # ---- break-even: dedicated reference server vs API ----
    ref = SERVERS[REFERENCE_SERVER]
    cap_asr = ref["vcpu"] * 730 * 3600 * UTILISATION / asr_cpu[best_asr_key]
    cap_render = ref["vcpu"] * 730 * 3600 * UTILISATION / (cpu["render_draft_540p"] + cpu["render_final"] + cpu["audio_mix"])
    be = {
        "asr": {"api_usd_per_video": asr_api, "server_usd_month": ref["usd_month"],
                "break_even_videos_month": ref["usd_month"] / asr_api,
                "one_server_capacity_videos_month": cap_asr,
                "note": "server only wins if break-even <= capacity"},
        "render_vs_shotstack_payg": {"api_usd_per_video": render_opts["api_shotstack_payg"],
                                    "server_usd_month": ref["usd_month"],
                                    "one_server_capacity_videos_month": cap_render},
        "render_vs_remotion_lambda_mid": {"api_usd_per_video": render_opts["remotion_lambda_low"] / 2 + render_opts["remotion_lambda_high"] / 2,
                                          "server_usd_month": ref["usd_month"],
                                          "one_server_capacity_videos_month": cap_render,
                                          "note": "Remotion licence min $100/month for companies >3 people not included per video"},
    }
    for k in ("render_vs_shotstack_payg", "render_vs_remotion_lambda_mid"):
        be[k]["break_even_videos_month"] = be[k]["server_usd_month"] / be[k]["api_usd_per_video"]

    # ---- monthly cost at a given volume (fixed server cost included, servers rounded up) ----
    import math
    llm_opus = sum(llm_cost["opus-5.5"].values())
    llm_mix = (llm_cost["sonnet-5.5"].get("script", 0) + llm_cost["haiku-5.5"].get("take_scoring_vision", 0)
               + llm_cost["opus-5.5"].get("edl", 0)
               + sum(v for k, v in llm_cost["sonnet-5.5"].items() if k.startswith("qa")))
    lic = API["remotion_licence_per_render"] * renders
    month_s = ref["vcpu"] * 730 * 3600 * UTILISATION
    cap_ff = month_s / pipeline_no_asr
    cap_ff_asr = month_s / (pipeline_no_asr + asr_cpu[best_asr_key])
    prep_cap = month_s / prep_cpu
    volume = {}
    for n in VOLUMES:
        row = {}
        for lname, lc in (("opus", llm_opus), ("mix", llm_mix)):
            row[f"A_scribe+shotstack_payg+{lname}"] = (
                n * (asr_api + API["shotstack_usd_per_min"][1] * out_min * renders + lc + storage)
                + math.ceil(n / prep_cap) * ref["usd_month"])
            row[f"B_scribe+remotion_lambda+{lname}"] = (
                n * (asr_api + sum(API["remotion_lambda_usd_per_min"]) / 2 * out_min * renders + lc + storage)
                + max(API["remotion_licence_min_month"], n * lic) + math.ceil(n / prep_cap) * ref["usd_month"])
            row[f"C_own_server_whisper+ffmpeg+{lname}"] = n * (lc + storage) + math.ceil(n / cap_ff_asr) * ref["usd_month"]
            row[f"D_scribe+own_server_ffmpeg+{lname}"] = (
                n * (asr_api + lc + storage) + math.ceil(n / cap_ff) * ref["usd_month"])
        volume[n] = {k: round(v) for k, v in row.items()}

    # ---- turnaround (wall seconds per video on the 8 vCPU test box, steps one after another) ----
    def wmed(runs):
        return statistics.median(r["wall_s"] for r in runs)
    lat = {c["label"]: c.get("latency_s", 0) for c in M.get("llm_calls", [])}
    turnaround = {
        "normalize": wmed(S["normalize"]["runs"]) * k_raw,
        "audio_extract_silence": wmed(S["audio"]["runs"]) * k_raw,
        "asr_" + best_asr_key: wmed(asr[best_asr_key]["runs"]) * k_raw,
        "frames": wmed(S["frames"]["variants"]["h512"]["runs"]) * k_raw,
        "llm_vision": lat.get("vision", 0), "llm_edl": lat.get("edl", 0),
        "audio_mix": wmed(S["audio_mix"]["runs"]) * k_out,
        "render_draft": wmed(S["render_draft"]["runs"]) * k_out,
        "llm_qa_x%d" % VIDEO["qa_rounds"]: lat.get("qa", 0) * VIDEO["qa_rounds"],
        "render_final": wmed(finals[VIDEO["final_preset"]]["runs"]) * k_out,
    }
    turnaround = {k: round(v, 1) for k, v in turnaround.items()}

    out = {
        "volume_month_usd": volume,
        "llm_mix_note": "mix = Sonnet script, Haiku take scoring, Opus EDL, Sonnet QA",
        "turnaround_s": turnaround, "turnaround_total_s": round(sum(turnaround.values()), 1),
        "assumptions": {"VIDEO": VIDEO, "UTILISATION": UTILISATION, "REFERENCE_SERVER": REFERENCE_SERVER,
                        "SERVERS": SERVERS, "GPU": GPU, "API": API, "LLM_PRICES": LLM_PRICES},
        "scaling": {"raw_s_bench": raw_s_bench, "raw_s_assumed": raw_s, "out_s": out_s},
        "vcpu_second_usd": {k: vcpu_second_price(k) for k in SERVERS},
        "cpu_s_per_video": {**{k: round(v, 1) for k, v in cpu.items()},
                            **{f"asr_{k}": round(v, 1) for k, v in asr_cpu.items()}},
        "llm_tokens_per_video": {k: [round(a), round(b)] for k, (a, b) in llm.items()},
        "llm_usd_per_video": {m: {k: round(v, 4) for k, v in d.items()} | {"total": round(sum(d.values()), 4)}
                              for m, d in llm_cost.items()},
        "storage_usd_per_video": round(storage, 4), "storage_gb_per_video": round(gb, 3),
        "asr_usd_per_video": {k: round(v, 5) for k, v in asr_opts.items()},
        "render_usd_per_video": {k: round(v, 4) for k, v in render_opts.items()},
        "totals_usd_per_video": {k: round(v, 3) for k, v in totals.items()},
        "capacity_per_server": capacity,
        "break_even": be,
        "best_asr_model": best_asr_key,
    }
    with open(os.path.join(os.path.dirname(mpath), "cost.json"), "w", encoding="utf-8") as f:
        json.dump(out, f, indent=1, ensure_ascii=False)

    p = print
    p(f"# Cost model ({os.path.dirname(mpath)})\n")
    p(f"Per video: {raw_s/60:.1f} min raw, {out_s:.0f} s output, {renders} renders, {VIDEO['qa_rounds']} QA rounds. "
      f"Reference server {REFERENCE_SERVER}: ${ref_price*3600:.4f} per vCPU-hour at {UTILISATION:.0%} use.\n")
    p("## CPU-seconds per video\n\n| Step | CPU-s | $ on ref server |\n|---|---:|---:|")
    for k, v in out["cpu_s_per_video"].items():
        p(f"| {k} | {v:.0f} | {v*ref_price:.4f} |")
    p("\n## ASR per video\n\n| Option | USD |\n|---|---:|")
    for k, v in asr_opts.items():
        p(f"| {k} | {v:.4f} |")
    p("\n## Render (draft + final) per video\n\n| Option | USD |\n|---|---:|")
    for k, v in render_opts.items():
        p(f"| {k} | {v:.4f} |")
    p("\n## LLM per video\n\n| Step | tokens in/out | Opus | Sonnet | Haiku |\n|---|---|---:|---:|---:|")
    for k, (a, b) in llm.items():
        p(f"| {k} | {a:,.0f} / {b:,.0f} | {llm_cost['opus-5.5'][k]:.4f} | {llm_cost['sonnet-5.5'][k]:.4f} | {llm_cost['haiku-5.5'][k]:.4f} |")
    p(f"\nStorage (R2, {VIDEO['storage_months']} months, {gb:.2f} GB): ${storage:.4f}\n")
    p("## Total per video (own-server rows assume the server is 70% busy; the volume table below includes "
      "the full monthly server price)\n\n| Option | USD |\n|---|---:|")
    for k, v in totals.items():
        p(f"| {k} | {v:.3f} |")
    p("\n## Monthly cost by volume (USD, servers rounded up to whole machines)\n")
    p("mix = Sonnet script, Haiku take scoring, Opus EDL, Sonnet QA\n")
    keys = list(volume[VOLUMES[0]].keys())
    p("| Option | " + " | ".join(f"{n:,}/month" for n in VOLUMES) + " |\n|---|" + "---:|" * len(VOLUMES))
    for k in keys:
        p(f"| {k} | " + " | ".join(f"{volume[n][k]:,}" for n in VOLUMES) + " |")
    p("\n## Turnaround per video on the 8 vCPU test box (wall seconds, sequential)\n\n| Step | s |\n|---|---:|")
    for k, v in turnaround.items():
        p(f"| {k} | {v:.0f} |")
    p(f"| total | {sum(turnaround.values()):.0f} |")
    p("\n## Videos per month on one server (70% load)\n\n| Server | $/month | ffmpeg only (API ASR) | + local Whisper |\n|---|---:|---:|---:|")
    for k, v in capacity.items():
        p(f"| {k} | {SERVERS[k]['usd_month']:.0f} | {v['videos_month_ffmpeg_only_api_asr']:,} | {v['videos_month_with_local_asr']:,} |")
    p("\n## Break-even (reference server, whole server dedicated to the step)\n\n| Step | API $/video | Server $/month | Break-even videos/month | One server handles |\n|---|---:|---:|---:|---:|")
    for k, v in be.items():
        p(f"| {k} | {v['api_usd_per_video']:.4f} | {v['server_usd_month']:.0f} | {v['break_even_videos_month']:,.0f} | {v['one_server_capacity_videos_month']:,.0f} |")


if __name__ == "__main__":
    main()
