"""Prompt text for the look, edit, revise/fix and check calls (Vietnamese, like the rest of the product)."""
import json

from . import config

SYS_LOOK = ("Bạn là trợ lý dựng video, đánh giá chất lượng hình ảnh footage shop tự quay bằng điện thoại. "
            "Chấm khách quan, ngắn gọn.")

SYS_EDIT = ("Bạn là biên tập viên dựng video ngắn bán hàng (TikTok/Reels/Shorts) cho các shop online ở Việt Nam. "
            "Bạn nhận kịch bản, danh sách clip shop đã quay kèm lời nói nhận dạng từ giọng nói (có mốc thời gian từng từ) "
            "và nhận xét hình ảnh, rồi trả về bản dựng (EDL) dạng JSON theo đúng schema. Chỉ dùng clip có trong danh sách. "
            "Không bịa thông tin sản phẩm.")

SYS_CHECK = "Bạn là người kiểm duyệt chất lượng video ngắn bán hàng trước khi giao cho shop. Nhận xét bằng tiếng Việt, cụ thể."


def look_intro(n_clips):
    return (f"Dưới đây là khung hình lấy mẫu từ {n_clips} clip shop quay bằng điện thoại (đã đưa về khổ dọc 9:16; "
            "clip ngang được đặt giữa nền mờ). Với MỖI clip, chấm 1-5: sharpness (độ nét), stability (ổn định, ít rung), "
            "lighting (ánh sáng), framing (bố cục, chủ thể rõ trong khung). description: một câu ngắn tiếng Việt tả "
            "thấy gì trong clip. best_cover_second: giây có khung đẹp nhất để làm ảnh bìa. usable_start/usable_end: "
            "khoảng giây dùng được (bỏ đoạn rung, mờ, tay che, đang đưa máy) — với clip có người nói thì để cả clip.")


def look_clip_header(alias, c, secs):
    kind = "b-roll (cảnh phụ)" if c.get("scene") is None else f"cảnh {c['scene'] + 1}"
    return (f"CLIP {alias} ({kind}, dài {c['duration']:.1f}s): {len(secs)} khung, lần lượt ở giây "
            + ", ".join(f"{s:g}" for s in secs))


def _words_compact(words, limit=1500):
    ws = words[:limit]
    s = " ".join(f"{w[0]}@{w[1]:.2f}" for w in ws)
    if len(words) > limit:
        s += f" …(còn {len(words) - limit} từ)"
    return s


def clips_block(ctx):
    out = []
    for cid, c in sorted(ctx["clips"].items(), key=lambda kv: kv[1].get("order", 0)):
        kind = "b-roll (không gán cảnh)" if c.get("scene") is None else f"cảnh {c['scene']}"
        head = f"CLIP {c['alias']} | {kind} | dài {c['duration']:.2f}s | thứ tự tải lên {c.get('order', 0) + 1}"
        if not c.get("has_audio"):
            head += " | KHÔNG có tiếng"
        lk = c.get("look")
        if lk:
            head += (f"\n  Hình: {lk.get('description', '')} (nét {lk.get('sharpness')}, ổn định {lk.get('stability')}, "
                     f"sáng {lk.get('lighting')}, bố cục {lk.get('framing')}; dùng được {lk.get('usable_start')}"
                     f"-{lk.get('usable_end')}s; bìa đẹp ở {lk.get('best_cover_second')}s)")
        sil = c.get("silences") or []
        if sil:
            head += "\n  Khoảng lặng: " + ", ".join(f"{a}-{b}" for a, b in sil[:40])
        words = c.get("words") or []
        head += "\n  Lời (từ@giây): " + (_words_compact(words) if words else "(không có lời nói)")
        out.append(head)
    return "\n\n".join(out)


def script_block(ctx):
    sc = ctx.get("script") or {}
    scenes = ctx.get("scenes") or []
    lines = [f"VIDEO: {ctx.get('title', '')}"]
    if ctx.get("brief"):
        lines.append(f"BRIEF: {ctx['brief'][:1500]}")
    if scenes:
        lines.append(f"HOOK: {sc.get('hook', '')}")
        for i, s in enumerate(scenes):
            lines.append(f"Cảnh {i} [{s.get('shot', 'other')}] ~{s.get('seconds', '?')}s\n  Lời: {s.get('line') or '(không lời)'}"
                         f"\n  Hình: {s.get('visual', '')}")
        lines.append(f"CTA: {sc.get('cta', '')}")
        lines.append(f"Thời lượng mong muốn: {target_seconds(ctx)} giây")
    return "\n".join(lines)


def target_seconds(ctx):
    sc = ctx.get("script") or {}
    try:
        t = int(sc.get("duration_seconds") or 0)
    except (TypeError, ValueError):
        t = 0
    if t <= 0:
        t = sum(int(s.get("seconds") or 0) for s in ctx.get("scenes") or []) or 45
    return max(10, min(t, int(config.MAX_OUTPUT_S)))


def rules(ctx, captions):
    scripted = bool(ctx.get("scenes")) and any(c.get("scene") is not None for c in ctx["clips"].values())
    r = ["QUY TẮC:",
         "- Mọi thời gian tính bằng giây bên trong clip của đoạn đó (in, out, zooms.at, cutaways.at). cutaways.src_in là giây trong clip chèn.",
         "- in/out: bỏ khoảng lặng đầu/cuối và phần nói vấp/lặp; chừa ~0.1-0.2s trước từ đầu và ~0.2s sau từ cuối; không cắt giữa từ."]
    if scripted:
        r += ["- Các đoạn theo đúng thứ tự cảnh của kịch bản. Mỗi cảnh chọn MỘT take tốt nhất (đọc đủ ý, rõ, không vấp; "
              "hình nét, ổn định). Có thể lấy phần sạch trong một take có vấp. Có thể dùng 2 đoạn liền nhau của cùng một take "
              "để cắt bỏ một chỗ vấp ở giữa (cùng scene, cùng clip).",
              "- Cảnh không có clip nào: bỏ qua và ghi rõ trong notes.",
              "- Cảnh sản phẩm/b-roll không có lời: dùng khoảng dùng được của clip, dài khoảng số giây của cảnh, keep_audio=false.",
              "- Clip b-roll (không gán cảnh): dùng làm cutaways chèn lên đoạn nói (hình thay bằng b-roll, tiếng nói vẫn chạy), "
              "mỗi lần 1.5-3s, đặt ở chỗ lời nói nhắc tới thứ có trong b-roll. Có thể dùng b-roll làm đoạn riêng cho cảnh sản phẩm.",
              "- scene = chỉ số cảnh (0 là cảnh đầu); -1 nếu đoạn không thuộc cảnh nào."]
    else:
        r += ["- Không có kịch bản: tự sắp xếp các clip thành một video mạch lạc (mở đầu thu hút, nội dung, kết kêu gọi), "
              "chọn những phần nói hay và rõ nhất, bỏ phần lặp/vấp/lan man. scene = -1 cho mọi đoạn."]
    r += [f"- Tổng thời lượng các đoạn gần {target_seconds(ctx)} giây (không bao giờ quá {int(config.MAX_OUTPUT_S)} giây).",
          f"- zooms: punch zoom (phóng to tức thì rồi trả lại), tối đa {3} lần cả video, ở ý quan trọng (hook, kết quả, giá). "
          "dur 1-2.5, scale 1.08-1.2. Không zoom đoạn đang có cutaway.",
          f"- hook_text: chữ nổi 3 giây đầu, tối đa {config.HOOK_MAX} ký tự. cta_text: chữ màn kết, tối đa {config.CTA_MAX} ký tự "
          "(mặc định theo CTA của kịch bản).",
          "- music_volume: 0.15-0.35 (nhỏ khi nói nhiều).",
          "- cover: clip và giây làm ảnh bìa (khung đẹp, chủ thể rõ).",
          "- notes: 1-3 câu tiếng Việt tóm tắt cho chủ shop đã chọn gì, bỏ gì và vì sao (ví dụ take nào bị vấp, cảnh nào thiếu)."]
    if captions:
        r.append("- caption_lines: phụ đề đúng lời thật được nói trong đoạn đã chọn, sửa lỗi nhận dạng giọng nói dựa vào "
                 "kịch bản (tên sản phẩm, tên shop), viết số và giá đúng như lời nói (ví dụ 'một trăm tám mươi chín nghìn'), "
                 "mỗi dòng 3-7 từ. Đoạn keep_audio=false có thể để trống.")
    else:
        r.append("- Video không có phụ đề: caption_lines để mảng rỗng.")
    return "\n".join(r)


def edit_prompt(ctx, captions):
    return (script_block(ctx) + "\n\nCÁC CLIP:\n" + clips_block(ctx) + "\n\n" + rules(ctx, captions)
            + "\n\nTrả về bản dựng JSON theo schema.")


def revise_prompt(ctx, captions, current_model_edl, request, header="GÓP Ý CỦA SHOP"):
    return (script_block(ctx) + "\n\nCÁC CLIP:\n" + clips_block(ctx) + "\n\n" + rules(ctx, captions)
            + "\n\nBẢN DỰNG HIỆN TẠI:\n" + json.dumps(current_model_edl, ensure_ascii=False)
            + f"\n\n{header}:\n{request}\n\n"
            "Sửa bản dựng theo đúng yêu cầu trên, giữ nguyên những phần không được nhắc tới. Trả về TOÀN BỘ bản dựng mới "
            "theo schema; notes tóm tắt ngắn đã sửa gì.")


def retry_suffix(errors, prev):
    return ("\n\nBẢN DỰNG BẠN VỪA TRẢ VỀ CÓ LỖI:\n- " + "\n- ".join(errors[:20])
            + "\nBản đó:\n" + json.dumps(prev, ensure_ascii=False)[:20000]
            + "\nHãy sửa các lỗi trên và trả lại toàn bộ bản dựng.")


def check_prompt(ctx, edl, segs, caps, total, n_frames):
    script = script_block(ctx)
    capl = "\n".join(f"Đoạn {i + 1} (cảnh {s['scene'] if s.get('scene') is not None else '-'}, "
                     f"{s['out_start']:.1f}-{s['out_start'] + s['out'] - s['in']:.1f}s): {c}"
                     for i, (s, c) in enumerate(zip(segs, caps)))
    return (f"Trên là {n_frames} khung hình của bản nháp (540x960) dài {total + config.END_CARD_S:.1f}s, dựng từ footage thật "
            f"shop tự quay.\n{script}\n\nPHỤ ĐỀ TỪNG ĐOẠN:\n{capl}\n\nHook: {edl.get('hook_text')} | CTA: {edl.get('cta_text')}"
            f" | Phụ đề: {'bật' if edl.get('captions', True) else 'tắt'}\n\n"
            "Kiểm tra theo checklist (mỗi mục một item, text là tên mục + nhận xét ngắn): (1) 3 giây đầu có hook rõ; "
            "(2) đúng thứ tự và đủ ý kịch bản; (3) phụ đề khớp lời, đúng chính tả, đúng tên sản phẩm và giá; (4) chữ không che "
            "chủ thể, nằm trong vùng an toàn; (5) có CTA cuối; (6) nhịp không lê thê; (7) không có lời hứa quá đà; "
            "(8) hình ảnh rõ, không có cảnh hỏng (đen, mờ, rung mạnh).\n"
            "fixes: chỉ những sửa đổi CỤ THỂ làm được bằng cách sửa bản dựng (đổi điểm cắt, đổi take, sửa chữ phụ đề/hook/CTA, "
            "bỏ/thêm zoom hoặc chèn b-roll), segment là số thứ tự đoạn (1 là đầu). Không có gì cần sửa thì để mảng rỗng.")
