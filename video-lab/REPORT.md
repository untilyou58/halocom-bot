# Đo thật chi phí từng bước làm video tự động

> Chạy ngày 4/12/2026. Số liệu thô nằm ở `results/20261204-080726/metrics.json`, bảng chi phí ở `results/20261204-080726/cost.json` (file `cost-report.md` thiếu bảng "tổng mỗi video" do lỗi in, dùng `cost.json` hoặc báo cáo này). Hai video mẫu để xem: `results/20261204-080726/sample-final.mp4` (bản cuối 1080x1920) và `sample-draft.mp4` (bản nháp 540x960). Có thêm `sample-remotion.mp4` (cùng bản dựng nhưng render bằng Remotion).

## 1. Kết luận nhanh

- **Phần tính toán (cắt, chuẩn hóa, nghe, render) rất rẻ.** Một video (5 phút footage, ra 62 giây) tốn khoảng **900 CPU-giây** cho ffmpeg, cộng khoảng **540 CPU-giây** nếu tự chạy Whisper. Trên một máy thuê 8 vCPU, phần này tốn chưa tới **1,5 cent (khoảng 400 đồng) mỗi video**, và một máy như vậy làm được **khoảng 10.000 video/tháng**.
- **Tiền thật nằm ở Claude.** Dùng Opus cho mọi bước thì khoảng **0,76 USD/video**, gần hết tổng chi phí. Bước "AI xem khung hình chấm take" tốn nhất (khoảng 0,30 USD với Opus). Dùng Haiku/Sonnet cho các bước nhẹ thì còn **khoảng 0,32 USD**.
- **Tổng chi phí mỗi video:** khoảng **0,82 USD** nếu dùng Opus ở mọi bước, và **khoảng 0,39 USD** nếu chia model hợp lý (tính cả máy chủ, lưu trữ và ASR). Bản phương án ước 0,8–1,6 USD, nên con số đo được nằm ở mức thấp của khoảng đó.
- **Render: nên tự chạy ffmpeg trên máy thuê, không cần Shotstack.** Shotstack trả theo lượt (0,20 USD/phút) tốn khoảng 0,41 USD/video, gấp khoảng 190 lần tự render. Từ khoảng **300 video/tháng** trở lên, riêng phần render đã đủ trả tiền một máy thuê.
- **Remotion ngốn nhiều hơn ffmpeg rất nhiều:** gấp **3,6 lần CPU** và khoảng **11 GB RAM** (ffmpeg chỉ cần 1,8 GB) cho cùng một video. Tính ra tiền thì vẫn rẻ (khoảng 1,3 cent/video), nhưng máy phải có 32 GB RAM.
- **Nghe giọng nói (ASR):** Whisper `large-v3-turbo` có bật lọc khoảng lặng (VAD) cho tỉ lệ sai từ **5,8%** trên CPU, mất khoảng 2,4 phút cho một video. Gọi ElevenLabs Scribe chỉ tốn **1,7 cent/video**. Hai bên chênh nhau chưa tới 1,5 cent mỗi video, nên **chọn theo độ chính xác trên footage thật**, đừng chọn theo giá. Phép đo ở đây chưa đủ để chấm Scribe.

## 2. Máy và điều kiện chạy thử

| Mục | Giá trị |
|---|---|
| Máy | Windows 11, CPU Intel i5-12400F (6 nhân/12 luồng), 64 GB RAM, GPU RTX 4060 8 GB |
| Môi trường chạy | Docker Desktop (WSL2), cấp **8 vCPU, 23,5 GB RAM** |
| Phần mềm | ffmpeg 5.1.9 (Debian 12), faster-whisper 1.1.1 / CTranslate2 4.9.1, Python 3.11, Remotion 4.0.545 (Node 20, Chrome headless) |
| Máy có rảnh không | **Không.** Máy đang chạy app thật (`halocom-bot-app-1`) và khoảng 20 container `infra-*`. GPU đã bị chiếm sẵn khoảng 3,5 GB |
| Tải máy (load 1 phút, trong VM 8 vCPU) | Lúc chạy dao động 2–12. Phần lớn là do chính bài test: ffmpeg và Whisper dùng hết 8 luồng |

Vì máy dùng chung, mọi chi phí đều tính theo **CPU-giây** (user + sys của tiến trình con, đo bằng `/usr/bin/time -v`), không tính theo thời gian chờ. Mỗi bước nặng chạy **2 lần** (Remotion 3 lần), bảng dưới ghi số nhỏ nhất và số giữa. Hai lần chạy chỉ lệch nhau dưới 3%.

## 3. Footage giả lập

- **Kịch bản:** review son kem lì "Velvet Rosé", 7 cảnh (hook, vấn đề, cận sản phẩm, dùng thử, kết quả sau 4 tiếng, giá và ưu đãi, CTA). Lời thoại nằm trong `bench.py` (`SCRIPT`).
- **Mỗi cảnh quay 2 take.** Take 2 đọc trơn tru. Take 1 có vấp ("... ờ... em nói lại nha"), có một khoảng dừng thêm, và lặp lại một cụm từ.
- **Giọng đọc:** edge-tts `vi-VN-HoaiMyNeural` (giọng nữ, tự nhiên). Có thêm tiếng ồn hồng (pink noise). Nền ồn thấp hơn giọng khoảng 23 dB: nền khoảng -52 dB, mức trung bình cả đoạn khoảng -29 dB.
- **Hình:** 1080x1920, 30 khung/giây, H.264 khoảng 12 Mbps giống điện thoại. Có hình chuyển động, giả rung tay, giả nhiễu cảm biến, chữ lời thoại và đồng hồ "REC".
- **Tổng:** 14 take, **258 giây (4,3 phút), 389 MB**. Chi phí ở mục 8 được quy đổi ra **5 phút** footage.

## 4. Bảng đo từng bước (trên 4,3 phút footage, video ra 62 giây)

| Bước | Thời gian chờ (min / giữa) | CPU-giây (min / giữa) | RAM đỉnh | Đĩa tạo ra | Chất lượng |
|---|---:|---:|---:|---:|---|
| Chuẩn hóa 14 take (x264 veryfast CRF 20, AAC, loudnorm) | 86,9 / 90,0 s | 465 / 467 | 0,7 GB | 520 MB | đủ 14 file 1080x1920@30 |
| Tách WAV 16 kHz + tìm khoảng lặng | 3,5 / 3,6 s | 2,2 / 2,3 | 60 MB | 8 MB | |
| ASR Whisper `small` (CPU int8) | 127 / 129 s | 370 / 374 | 0,8 GB | model 0,49 GB | WER 11,2% |
| ASR Whisper `medium` (CPU int8) | 264 / 267 s | 809 / 816 | 2,2 GB | model 1,53 GB | WER **5,4%** |
| ASR `large-v3-turbo` (CPU int8) | 129 / 130 s | 493 / 495 | 2,1 GB | model 1,62 GB | WER 8,9% (bịa câu ở khoảng lặng) |
| ASR `large-v3-turbo` + VAD (CPU int8) | 122 / 123 s | 464 / 467 | 2,1 GB | (cùng model) | WER **5,8%** |
| ASR `large-v3-turbo` + VAD + đưa kịch bản làm gợi ý | 119 / 120 s | 455 / 457 | 2,1 GB | | WER 13,5% (bỏ mất đoạn vấp) |
| ASR `large-v3-turbo` trên **GPU** RTX 4060 (fp16) | 11,0 / 11,1 s (nghe 8,5 s) | 22 | 1,7 GB RAM + khoảng 2,3 GB VRAM | | WER 9,7% (không VAD) |
| Lấy khung hình 1 khung/giây, cao 512 px | 20,7 / 20,7 s | 88 / 88 | 164 MB | 7,7 MB (258 ảnh) | |
| Lấy khung hình 1 khung/giây, cao 768 px | 20,7 / 20,7 s | 88 / 88 | 177 MB | 15,6 MB | |
| Trộn âm thanh (ghép lời, nhạc tự nhỏ khi có tiếng nói, chuẩn -14 LUFS 2 lượt) | 3,6 / 3,7 s | 3,6 / 3,8 | 154 MB | | |
| Render nháp 540x960 (veryfast) | 10,1 / 10,1 s | 42 / 42 | 1,3 GB | 10,7 MB | -14,0 LUFS |
| Render cuối 1080x1920, preset **veryfast** | 18,3 / 18,3 s | 100 / 100 | 1,6 GB | 64,5 MB | |
| Render cuối, preset **medium** | 31,1 / 31,1 s | 209 / 209 | 1,8 GB | 64,8 MB | đạt cả 7 tiêu chí kỹ thuật (mục 7) |
| Render cuối, preset **slow** | 45,7 / 45,9 s | 298 / 299 | 1,9 GB | 64,9 MB | |
| Render cuối bằng **Remotion** (x264 medium, 4 luồng song song) | 137 / 141 s | 731 / 747 (đo theo cgroup) | **11,0 GB** (bộ nhớ tiến trình, cả container 12,4–12,6 GB) | 71,6 MB | |

Ghi chú:
- **Render (nháp và cuối) gồm hết các bước:** cắt theo bản dựng, punch-in zoom (3 lần), phụ đề karaoke tô từng chữ (font Be Vietnam Pro, nằm trong vùng an toàn) và 2 giây màn kết.
- **Ba preset cho ra file gần bằng nhau** vì cùng bitrate 9 Mbps. Preset chậm hơn cho hình đẹp hơn ở cùng dung lượng, nhưng chưa **đo điểm chất lượng hình** (không có VMAF), nên không nói được đẹp hơn bao nhiêu.
- **Remotion phải đo CPU theo cả container** vì Chrome đẻ ra nhiều tiến trình. Đóng gói (bundle) tốn thêm khoảng 20 CPU-giây, chỉ làm một lần khi khởi động.

## 5. Nghe giọng nói (ASR): đọc kỹ phần này

Tỉ lệ sai từ (WER) tính trên 517 từ của cả 14 take, đã bỏ chữ hoa, dấu câu và đổi số ra chữ ("189.000" thành "một trăm tám mươi chín nghìn"):

| Model | WER chung | Take sạch | Take có vấp | CPU-giây / 1 phút âm thanh | Tốc độ so với thời gian thật |
|---|---:|---:|---:|---:|---:|
| small | 11,2% | 11,4% | 11,1% | 86 | 0,48 (2 lần nhanh hơn) |
| medium | **5,4%** | 7,1% | **4,2%** | 188 | 1,0 (bằng thời gian thật) |
| large-v3-turbo | 8,9% | **2,8%** | 13,1% | 115 | 0,48 |
| large-v3-turbo + VAD | 5,8% | 3,3% | 7,5% | 108 | 0,46 |
| turbo + VAD + gợi ý kịch bản | 13,5% | **0%** | 22,9% | 106 | 0,44 |
| large-v3-turbo GPU (fp16) | 9,7% | | | 5 (CPU) | **0,033 (30 lần nhanh hơn)** |
| large-v3 | **không đo được** (xem mục 10) | | | | |

Những điều rút ra:
- **Lỗi hay gặp nhất là tên riêng và từ tiếng Anh.** "Velvet Rosé" thành "VVT Rosé" hoặc "vết rô xế", "son" thành "xong" hoặc "song", "shop" thành "xót". Phụ đề sẽ sai đúng mấy chỗ quan trọng này.
- **Turbo không bật VAD thì bịa câu** ở khoảng lặng cuối take, ví dụ "Hãy subscribe cho kênh La La School...". **Luôn bật VAD.**
- **Đưa nguyên lời kịch bản làm gợi ý (initial_prompt) là con dao hai lưỡi.** Take sạch thì đúng 100% (cả tên sản phẩm), nhưng Whisper **bỏ luôn đoạn nói vấp**, trong khi chọn take lại cần biết chỗ vấp. Nên dùng gợi ý ngắn (tên sản phẩm, tên shop), không đưa cả câu.
- **Claude sửa được lỗi nhận dạng khi viết phụ đề.** Ở bước lên bản dựng, phụ đề Claude viết đã sửa đúng "Velvet Rosé", "son", "shop" theo kịch bản. Phương án dựa vào việc biết trước kịch bản là đúng hướng.
- **GPU nhanh hơn khoảng 15 lần về thời gian chờ** (8,5 giây thay vì 2 phút cho 4,3 phút âm thanh). Tuy vậy CPU đã đủ nhanh và đủ rẻ, nên GPU chỉ đáng thuê khi cần trả kết quả gần như ngay.

## 6. Claude: gọi thật và tốn bao nhiêu

Gọi 4 lần tới `claude-opus-5-5`, effort `medium`:

| Bước | Gửi đi | Token vào | Token ra | Thời gian chờ | Tiền (Opus) | Kết quả |
|---|---|---:|---:|---:|---:|---|
| Viết kịch bản từ brief | brief sản phẩm | 607 | 3.232 | 32 s | 0,067 USD | JSON 7 cảnh hợp lệ (`llm-script.json`) |
| Chấm take bằng khung hình | **258 ảnh** 288x512 | 55.395 | 2.264 | 25 s | 0,267 USD | JSON điểm từng take hợp lệ |
| Lên bản dựng (EDL) | kịch bản + transcript từng từ của 14 take | 6.117 | 6.608 | 54 s | 0,157 USD | **Hợp lệ ngay lần đầu, đã dùng để render** |
| Tự kiểm tra bản nháp | 12 khung 540x960 + phụ đề | 10.087 | 3.765 | 39 s | 0,116 USD | Chỉ ra lỗi thật (xem dưới) |
| **Cộng** | | **72.206** | **15.869** | | **0,61 USD** | |

- **Ảnh tốn token đúng như công thức** (rộng x cao / 750): ước 197 token mỗi ảnh, thực tế khoảng 215 vì có thêm chữ nhãn.
- **Bản dựng Claude viết khá tốt.** Cả 7 cảnh đều chọn đúng take sạch (take 2) và giải thích được vì sao take 1 hỏng ("vấp 'ờ em nói lại nha' và lặp 'Hôm nay em'"). Điểm cắt vào/ra chừa đúng 0,1–0,2 giây. Zoom đặt ở hook, ở câu "80%" và ở câu giá. Tổng dài 60,0 giây (khung yêu cầu 45–60).
- **Vòng tự kiểm tra bắt được một lỗi thật của code dựng:** phụ đề cảnh S2 tràn sang S3 khoảng 0,2 giây. Lỗi này đã được sửa rồi render lại. Nó cũng nhắc chữ đè lên chủ thể và CTA hiện quá ngắn. Hai chỗ này phần lớn do footage giả có sẵn khối chữ to giữa hình, nhưng cho thấy vòng kiểm tra có ích.
- **Chi phí Claude cho một video**, quy ra 5 phút footage với 2 vòng kiểm tra:

| Bước | Opus 5.5 | Sonnet 5.5 | Haiku 5.5 |
|---|---:|---:|---:|
| Viết kịch bản | 0,067 | 0,034 | 0,002 |
| Chấm take bằng khung hình (300 ảnh) | 0,303 | 0,151 | 0,008 |
| Lên bản dựng | 0,161 | 0,080 | 0,004 |
| Tự kiểm tra x2 | 0,231 | 0,116 | 0,006 |
| **Cộng** | **0,76** | **0,38** | **0,02** |

Kết hợp gợi ý (Sonnet viết kịch bản, Haiku chấm khung hình, Opus lên bản dựng, Sonnet kiểm tra): khoảng **0,32 USD/video**. Phần token vào ở đây chưa có kho tri thức của shop. Khi có kho tri thức, phần viết kịch bản sẽ tăng (phương án ước khoảng 10k token vào), nhưng có thể bật prompt caching.

## 7. Kiểm tra kỹ thuật bản cuối (`sample-final.mp4`)

| Tiêu chí | Đo được | Đạt? |
|---|---|---|
| Khổ hình | 1080x1920, 30 khung/giây | Có |
| Mã hóa | MP4, H.264 High, yuv420p | Có |
| Âm thanh | AAC 48 kHz stereo 192 kbps | Có |
| Bitrate hình | 8,16 Mbps (tổng 8,36) | Có (khung 8–12) |
| Âm lượng | **-14,0 LUFS**, đỉnh thật -1,4 dBFS, LRA 3,1 LU | Có |
| Thời lượng | 61,97 giây (60 giây nội dung + 2 giây màn kết) | Có |

Bản nháp cũng ra đúng -14,0 LUFS. Nhạc nền tự nhỏ đi khi có người nói (dùng sidechaincompress), phụ đề tô vàng từng chữ đúng nhịp, và chữ tiếng Việt có dấu hiển thị đúng.

## 8. Chi phí cho một video

Giả định chung: 5 phút footage, video ra 62 giây, 1 bản nháp, 1 bản cuối, 2 vòng tự kiểm tra, lưu trên R2 trong 2 tháng (1,13 GB). Máy tham chiếu là Hetzner CCX33 (8 vCPU riêng, 32 GB RAM), khoảng **127 USD/tháng**, giả định máy bận 70% thời gian. Mọi giả định và nguồn giá nằm ở đầu file `cost_model.py`.

**Từng bước:**

| Bước | Thuê API | Tự chạy trên máy CPU | Tự chạy GPU |
|---|---:|---:|---:|
| Nghe giọng nói | Scribe: 0,0167 | turbo+VAD: 0,0047 (542 CPU-giây) | RunPod serverless: 0,0062. Pod 4090 thuê theo giờ: 0,0013 nếu luôn bận |
| Chuẩn hóa + lấy khung hình | (không có API tương đương) | 0,0056 (645 CPU-giây) | |
| Render nháp + cuối | Shotstack trả theo lượt: 0,41. Shotstack gói Volume: 0,10. Remotion Lambda: 0,06–0,08 + phí giấy phép | **ffmpeg: 0,0022** (255 CPU-giây). Remotion: 0,013 (khoảng 1.500 CPU-giây) | không dùng |
| Claude | Opus 0,76. Kết hợp 0,32 | | |
| Lưu trữ R2 | 0,034 | | |

**Cộng mỗi video:** các dòng tự chạy giả định máy bận 70%. Bảng theo quy mô ở dưới tính đủ tiền thuê máy.

| Phương án | Opus cho mọi bước | Kết hợp model |
|---|---:|---:|
| A. Scribe + Shotstack (trả theo lượt) + Claude | 1,23 | khoảng 0,79 |
| B. Scribe + Remotion Lambda + Claude | 0,89 | khoảng 0,45 |
| C. Tự chạy Whisper + ffmpeg + Claude | **0,81** | **khoảng 0,37** |
| D. Scribe + tự chạy ffmpeg + Claude | 0,82 | khoảng 0,38 |

**Tiền mỗi tháng theo quy mô** (USD, gồm cả tiền thuê máy, làm tròn lên nguyên máy). Ba mức quy mô lấy theo mục 5.3 của phương án. Phương án B cộng thêm phí giấy phép Remotion tối thiểu 100 USD/tháng:

| Phương án | 100 video | 1.000 video | 6.000 video |
|---|---:|---:|---:|
| A. Scribe + Shotstack trả theo lượt + Opus | 250 | 1.353 | 7.479 |
| B. Scribe + Remotion Lambda + Opus | 314 | 1.091 | 5.431 |
| C. Tự chạy Whisper + ffmpeg + Opus | 207 | 923 | 4.902 |
| D. Scribe + tự chạy ffmpeg + Opus | 209 | 940 | 5.002 |
| A. Như trên, kết hợp model | 206 | 908 | 4.812 |
| B. Như trên, kết hợp model | 269 | 647 | 2.765 |
| **C. Như trên, kết hợp model** | **163** | **479** | **2.235** |
| D. Như trên, kết hợp model | 164 | 495 | 2.335 |

**Một máy làm được bao nhiêu video mỗi tháng** (tính theo CPU-giây, máy bận 70%):

| Máy | Giá/tháng | Chỉ ffmpeg (ASR thuê ngoài) | ffmpeg + Whisper tự chạy |
|---|---:|---:|---:|
| Hetzner CCX33, 8 vCPU riêng, 32 GB | khoảng 127 USD | khoảng 16.300 | khoảng 10.200 |
| Hetzner AX42, máy riêng 8 nhân/16 luồng, 64 GB | khoảng 107 USD (+ phí cài đặt 49 EUR) | khoảng 32.600 | khoảng 20.400 |
| Viettel IDC T2.Gen 05, 8 vCPU, 16 GB | khoảng 94 USD | khoảng 16.300 | khoảng 10.200 |
| AWS c7i.2xlarge, 8 vCPU, 16 GB | khoảng 261 USD | khoảng 16.300 | khoảng 10.200 |

Số này tính như thể mỗi vCPU của nhà cung cấp mạnh bằng một luồng của máy test (i5-12400F). vCPU trên cloud thường chậm hơn, nên **hãy trừ hao 20–40%** (đây là ước đoán, chưa đo). Ngay cả khi trừ hao, một máy vẫn dư sức cho quy mô 6.000 video/tháng.

**Điểm hòa vốn** (một máy CCX33 khoảng 127 USD/tháng, dành riêng cho một việc):

| Việc | API tốn mỗi video | Hòa vốn khi đạt | Một máy chịu được |
|---|---:|---:|---:|
| Nghe giọng nói (so với Scribe) | 0,0167 USD | khoảng **7.600 video/tháng** | khoảng 27.000 video/tháng |
| Render (so với Shotstack trả theo lượt) | 0,41 USD | khoảng **310 video/tháng** | khoảng 58.000 video/tháng |
| Render (so với Remotion Lambda) | 0,07 USD | khoảng **1.800 video/tháng** | khoảng 58.000 video/tháng |

Đọc bảng này cho đúng: đằng nào cũng phải có một máy worker để chuẩn hóa và lấy khung hình (không có API làm thay). Khi đã có máy, **chạy thêm render ffmpeg trên đó gần như không tốn thêm đồng nào**. Whisper cũng vậy, chỉ tốn thêm khoảng 0,5 cent mỗi video khi máy còn dư sức.

**Thời gian chờ một video** trên máy test (8 vCPU, chạy lần lượt): chuẩn hóa 105 s, nghe 143 s, lấy khung hình 24 s, Claude chấm take 25 s, Claude lên bản dựng 54 s, trộn âm 4 s, render nháp 10 s, Claude kiểm tra 2 vòng 78 s, render cuối 31 s. **Tổng khoảng 8 phút.** Chạy song song (vừa nghe vừa lấy khung hình) có thể rút còn khoảng 5–6 phút.

## 9. Khuyến nghị cho từng bước

| Bước | Khuyến nghị | Lý do (theo số đo) |
|---|---|---|
| Chuẩn hóa, cắt, lấy khung hình | **Tự chạy ffmpeg trên máy worker riêng** | Không có API thay thế. 645 CPU-giây mỗi video, khoảng 0,6 cent |
| Nghe giọng nói | **Giai đoạn 0: thử Scribe và Whisper `large-v3-turbo` + VAD trên footage thật**, rồi chọn bên nào chính xác hơn. Nếu tự chạy thì dùng turbo + VAD trên CPU, không cần GPU | Hai bên chênh nhau dưới 1,5 cent/video. Turbo+VAD cho WER 5,8% và chạy nhanh gấp đôi thời gian thật. `medium` chính xác hơn một chút ở đoạn vấp nhưng tốn gấp 1,75 lần CPU. Đừng đưa cả lời kịch bản làm gợi ý |
| Chấm take bằng khung hình | **Haiku hoặc Sonnet, ảnh cao 512 px**, có thể lấy thưa hơn (1 khung mỗi 2 giây) | Opus tốn 0,30 USD/video, là bước đắt nhất. Ảnh 768 px tốn token gấp 2,2 lần |
| Viết kịch bản | Sonnet (thử thêm Opus cho kịch bản quan trọng) | Ít token, chênh lệch nhỏ. Cần xem chất lượng tiếng Việt |
| Lên bản dựng | **Opus** | Đúng ngay lần đầu, chọn take hợp lý, sửa được lỗi phụ đề. Tốn 0,16 USD |
| Tự kiểm tra | Sonnet, tối đa 2 vòng | Có bắt được lỗi thật. Mỗi vòng Opus tốn 0,12 USD |
| Render nháp | ffmpeg 540x960, preset veryfast | 42 CPU-giây, chờ 10 giây |
| Render cuối | **ffmpeg 1080x1920, preset medium, 9 Mbps** | 209 CPU-giây, chờ 31 giây. Preset veryfast tiết kiệm một nửa CPU. Preset slow tốn thêm 43% CPU cho chút chất lượng hình chưa đo được |
| Remotion | **Chưa cần cho bản đầu.** Phụ đề karaoke, zoom, nhạc tự nhỏ, chữ hook và CTA đều làm được bằng ffmpeg + phụ đề ASS. Nếu sau này cần hiệu ứng phức tạp thì tự chạy Remotion trên máy 32 GB RAM, đừng dùng Lambda | Remotion tốn 3,6 lần CPU và cần khoảng 11 GB RAM mỗi lần render (4 luồng). Lambda tốn khoảng 0,07 USD/video, cộng phí giấy phép từ 100 USD/tháng |
| Máy worker | **Một máy 8 vCPU (Hetzner CCX33 hoặc Viettel IDC 8 vCPU) là đủ** cho tới vài nghìn video/tháng. Chọn máy 32 GB nếu tính dùng Remotion | Cả quy trình ffmpeg + Whisper cần khoảng 1.450 CPU-giây mỗi video và RAM đỉnh khoảng 2 GB |

## 10. Hạn chế, nói thẳng

- **Footage là giả lập.** Hình là mẫu thử của ffmpeg, không phải người thật, và chỉ là H.264 1080p. Điện thoại thật hay quay **4K HEVC, có khi 60 khung/giây**, nên bước chuẩn hóa sẽ tốn hơn nhiều. Ước đoán (chưa đo) là gấp 3–5 lần CPU so với số ở trên. Footage có hạt nhiễu nên file chuẩn hóa lớn hơn file gốc (520 MB so với 389 MB).
- **Giọng đọc là TTS, không phải người thật cầm điện thoại.** Giọng TTS rõ, đều và đúng chuẩn, nên WER đo được ở đây là **mức tốt nhất có thể**. Footage thật có giọng địa phương, nói nhanh, tiếng vang, tiếng xe máy, nên WER sẽ cao hơn. Phải đo lại trên footage thật như phương án giai đoạn 0 đã đề ra.
- **Chưa thử ElevenLabs Scribe** (không có key). Giá Scribe lấy theo bảng giá, chưa biết độ chính xác.
- **Không đo được `large-v3`:** tải model 3,1 GB từ Hugging Face bị treo 2 lần (dừng ở 1,9 GB rồi 1,1 GB, hơn 10 phút không nhích), nên phải bỏ qua. `large-v3-turbo` là bản rút gọn và nhanh hơn của chính model này.
- **Máy test dùng chung và đang chạy dịch vụ thật,** load VM lúc đo là 2–12. Hai lần chạy lặp lại cho số rất sát nhau (lệch dưới 3%), nhưng CPU-giây vẫn có thể bị đội lên một chút khi máy bận.
- **Mới đo GPU một lần, rất ngắn** (2 lượt, mỗi lượt khoảng 11 giây, VRAM lên khoảng 2,3 GB). Lượt đo không bật VAD, nên WER GPU (9,7%) phải so với turbo không VAD trên CPU (8,9%). Hai số này gần nhau.
- **Remotion:** phép đo dùng 4 luồng render, mức mặc định là một nửa số nhân. Chưa chỉnh cache khung hình, nên RAM có thể giảm được nếu cấu hình lại. Mô hình chi phí cũng tính bản nháp Remotion tốn bằng bản cuối, tức là hơi cao hơn thực tế.
- **Giá máy chủ và API lấy từ trang các hãng ngày 4/12/2026.** Giá Viettel IDC lấy từ một trang tổng hợp. Giá Shotstack trên trang hiện tại là 0,05–0,20 USD/phút, thấp hơn mức 0,20–0,30 USD trong phương án. Tỉ giá được ước là 26.000 đồng/USD và 1,08 USD/EUR.
- **Bước đo dung lượng** đếm thư mục cache model Whisper bị trùng (ra 10,9 GB). Dung lượng thật là tổng các model đã tải: khoảng 3,6 GB cho small + medium + turbo.

## 11. Chạy lại

Chạy trong Git Bash, tại thư mục `video-lab`:

```bash
docker build -t videolab:latest .
./run.sh --new                                # chạy hết các bước (mất khoảng 1 giờ, phần lớn là ASR), gọi Claude 4 lần
./run.sh --steps render_final --force render_final   # chạy lại riêng một bước
./run.sh --asr-models "large-v3-turbo+vad"   # chỉ đo một model ASR
GPU=1 ./run.sh --steps asr_gpu               # phép thử GPU ngắn (xem nvidia-smi còn >= 3 GB trống)
docker build -t videolab-remotion:latest remotion
MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd -W):/lab" -v videolab_cache:/cache videolab-remotion:latest 4
python cost_model.py                          # in bảng chi phí, ghi cost.json
```

- **Đường dẫn và dọn dẹp:** model và file trung gian nằm trong Docker volume `videolab_cache`, khoảng 5 GB. Xóa bằng `docker volume rm videolab_cache`. Key Claude được đọc từ `../.env` (mount chỉ đọc) và không được ghi ra file nào.
- **Chạy tiếp từng phần:** `bench.py` bỏ qua các bước đã xong. Các bước gọi Claude không tự gọi lại, trừ khi thêm `--force`. Script cũng tự chặn nếu đã gọi quá 6 lần.
- **Đổi giả định:** sửa phần đầu file `cost_model.py` (giá máy, giá API, độ dài video, số vòng kiểm tra).
