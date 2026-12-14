# Phương án: Hồ sơ kênh (branding) và AI Content theo lộ trình

> Dựa trên tài liệu "BRIEF_AI_CONTENT" (tab "Brief chi tiết" và sơ đồ "Bản test") và code hiện có tới 14/12/2026. Chưa code.
>
> **Cập nhật 14/12/2026:** đã chốt 6 câu hỏi (xem mục 12). Đã thử đọc Fanpage của khách thử `thaybang` (xem mục 3.8).

---

## 1. Tóm tắt trong một phút

**Brief muốn:** AI Content hiểu "chất" của từng kênh (người dẫn là ai, nói giọng gì, quay kiểu gì, nội dung xoay quanh mấy nhóm chủ đề). Từ đó nó lên lộ trình đăng cả chu kỳ và viết kịch bản từng video. Sau khi đăng, nó học từ kết quả và từ những chỗ thầy sửa. Ngành đầu tiên là **đào tạo lái xe**.

**Mình đã có sẵn khoảng 40% nền móng:**

| Brief cần | Đang có trong code | Còn thiếu |
|---|---|---|
| Kịch bản theo cảnh, hook, CTA, caption | `content.rs`: `script` JSON + trợ lý lên lịch | Kịch bản chưa dựa vào phong cách kênh hay mẫu tham khảo |
| Lịch đăng, nhắc quay và đăng | Lịch nội dung + `notify.rs` | Chưa có "lộ trình" (tỷ lệ trụ cột, mức sẵn sàng, series) |
| Chỉnh bằng câu lệnh tự nhiên | `POST /v1/content/{id}/rewrite` | Chưa ghi lại chỗ thầy sửa để học |
| Giá và ưu đãi lấy từ dữ liệu thật | Kho tri thức (notebook) + prompt cấm bịa | Chưa có chiến dịch hay ưu đãi có cấu trúc, chưa kiểm số tự động |
| Hướng dẫn quay, nối AI Edit | Studio "Quay & dựng" + `video-worker` | Thiếu góc máy, địa điểm, đạo cụ trong từng cảnh |
| Hồ sơ phong cách kênh, thư viện phong cách và mẫu | Không có | **Toàn bộ** |
| Mức sẵn sàng của kênh, 3 chế độ tạo content | Không có | **Toàn bộ** |
| Kết quả sau đăng, vòng học | Không có | **Toàn bộ** |

**Đề xuất chính:**

1. **Làm đúng "Bản test" trong sơ đồ:** 4 bước chính (Thu thập → Học tham khảo → Lộ trình → Làm content), cộng vòng học và rào chắn. Tìm video thật trên mạng, nối Bot Sale và so sánh giữa các khách để bản sau.
2. **Làm bộ máy chung, nạp "gói ngành" lái xe trước.** Nền tảng phục vụ nhiều loại shop, nên phong cách, trụ cột, tệp khách, mẫu content và rào chắn của ngành lái xe là **dữ liệu** (một file JSON), không viết cứng vào code. Thêm ngành mới thì chỉ thêm file.
3. **Thay chat tự do bằng các bước có khuôn.** Mỗi bước AI trả về JSON theo schema cố định (giống cách planner đang dùng tool strict). Code kiểm tra lại kết quả (tỷ lệ, xen kẽ, giá) trước khi hiện ra. Trợ lý chat hiện tại được gộp vào trang Nội dung, đọc hồ sơ kênh và gọi chung các luồng này.
4. **Rào chắn có hai lớp:** code kiểm cứng (từ cấm, giá không có trong dữ liệu) rồi AI rẻ kiểm mềm (nội dung luật giao thông, hình ảnh học viên). Cảnh báo nào chưa được thầy xác nhận thì chưa cho duyệt kịch bản.
5. **Mỗi shop một hồ sơ kênh, không tính hạn mức, gộp trợ lý chat vào trang Nội dung** (đã chốt).
6. **Khách thử là `thaybang` (Dạy lái xe Hoàng Bằng).** Fanpage đã kết nối đọc được caption, ngày đăng, tương tác và lượt xem video, nên hồ sơ và hiện trạng kênh tự điền được phần lớn (mục 3.8).
7. **Ước tính khoảng 6–7 tuần cho một người**, chia 5 giai đoạn. Giai đoạn 0 là soạn nội dung gói ngành, và cần người hiểu nghề lái xe cùng làm.

---

## 2. Brief nói gì (tóm lại)

### 2.1. Bốn bước chính

1. **Thu thập, hình thành hồ sơ kênh.** Có 3 cách bắt đầu: chọn phong cách có sẵn, trả lời 5 câu hỏi, hoặc đưa 3–5 nội dung cũ để AI phân tích. Hồ sơ gồm: nhân vật, định vị, giọng điệu, cấu trúc video, nhận diện hình ảnh, 3–5 trụ cột kèm tỷ lệ, kịch bản mẫu đã duyệt và quy tắc riêng. Mỗi kênh có 1 phong cách chính và tối đa 1 phong cách phụ. Kênh đã hoạt động thì thu thêm số liệu để xếp vào 1 trong 3 mức: **Xây nền**, **Xây niềm tin** hoặc **Đẩy tuyển sinh/bán hàng**.
2. **Học tham khảo.** Bản test chỉ dùng thư viện mẫu nhỏ có sẵn ("Hình thức 2"), mỗi video chọn tối đa 2 mẫu. Phải ghi rõ đâu là mẫu do AI đề xuất. Không được bịa lượt xem hay tên kênh.
3. **Lộ trình.** Kế hoạch 7, 14 hoặc 30 ngày, số video mỗi tuần theo sức quay thật. Mỗi ý tưởng có: mục tiêu, trụ cột, mẫu, độ khó khi quay và liên kết series. Chủ đề phải xen kẽ, không đăng liền nhiều video cùng một dạng.
4. **Làm content.** AI phỏng vấn nhanh 2–3 câu, rồi viết kịch bản và hướng dẫn quay, tự kiểm quy tắc, sau đó thầy duyệt. Thầy sửa trực tiếp hoặc ra lệnh ("ngắn hơn", "đổi hook"), cũng có thể đổi mẫu rồi tạo lại.

### 2.2. Ba chế độ tạo content

- **A. Theo ưu đãi/chiến dịch:** nhập ưu đãi (hạng bằng, giá, quà, điều kiện, hạn), AI ra một nhóm video khai thác nhiều góc khác nhau của cùng ưu đãi.
- **B. Theo tệp khách:** chọn tệp (sinh viên, người bận rộn, người sợ lái, phụ huynh, người nâng hạng). AI phân tích nỗi lo và rào cản của tệp đó, rồi ra ý tưởng.
- **C. Xây kênh/thương hiệu cá nhân:** AI chia lịch theo trụ cột của hồ sơ.

### 2.3. Chạy xuyên suốt

- **Vòng học:** nhập lượt xem, tương tác và inbox sau khi đăng. Hệ thống ghi lại chỗ thầy sửa để lần sau viết đúng ý hơn.
- **Rào chắn:** không cam kết đậu; giá và ưu đãi chỉ lấy từ dữ liệu được nhập; nội dung về luật giao thông phải có người duyệt.

### 2.4. Để bản sau (theo sơ đồ)

Tìm video thật trên TikTok/Facebook/YouTube; nối Bot Sale bằng mã chiến dịch; so sánh giữa các khách và các gói thuê. AI Edit đã có sẵn, nên bản test **giữ cho kịch bản mới vẫn chạy được trong studio dựng**. Việc đưa logo, màu và font của hồ sơ vào bản dựng để bản sau.

---

## 3. Những quyết định thiết kế quan trọng

### 3.1. "Gói ngành" là dữ liệu, không phải code

Mỗi ngành là một file `src/library/<nganh>.json`, nhúng vào binary bằng `include_str!` (giống `src/prompts/system.md`). Bản test có `lai-xe.json` và một gói `chung.json` tối giản cho shop thường.

Một gói gồm:
- `styles`: 8 phong cách khởi đầu. Mỗi phong cách có mô tả, giọng điệu, xưng hô, 3 hook mẫu, 1 kịch bản mẫu, cách quay và điều cần tránh.
- `pillars`: các trụ cột gợi ý (mẹo lái, hậu trường, học viên, giải đáp, kinh nghiệm thi, tuyển sinh…).
- `segments`: các tệp khách mẫu kèm nỗi lo, câu hỏi và rào cản.
- `templates`: 20–30 công thức content (hook, góc tiếp cận, cách kể, nhịp, CTA, yếu tố tạo tương tác, độ khó, ví dụ).
- `questions`: 5 câu hỏi chọn phong cách, mỗi đáp án cộng điểm cho một vài phong cách.
- `guards`: cụm từ cấm ("cam kết đậu", "bao đậu", "100% đậu", "không cần học lý thuyết"…) và chủ đề cần người duyệt (luật, mức phạt, hạng bằng, quy trình sát hạch).
- `stage_rules`: ngưỡng xếp mức sẵn sàng và tỷ lệ trụ cột gợi ý cho từng mức.

**Vì sao không để trong DB ngay:** để thư viện nằm trong git thì dễ sửa, dễ review và không phải làm màn hình quản trị. Brief yêu cầu "chỉnh hồ sơ không làm đổi phong cách gốc", và cách này đáp ứng sẵn, vì hồ sơ là **bản sao** của phong cách. Khi admin cần tự sửa thư viện thì chuyển sang bảng `platform_library`. Cách này đã dùng với `platform_settings`, ghi đè lên giá trị mặc định.

### 3.2. Mỗi shop một hồ sơ kênh (đã chốt)

- Bản test: **mỗi tenant đúng 1 hồ sơ** (`UNIQUE (tenant_id)` trên `brand_profiles`). Giao diện không có chỗ chọn kênh.
- Vẫn để cột `content_items.profile_id` và `content_plans.profile_id`. Khi cần nhiều kênh (trung tâm và từng thầy) thì chỉ cần bỏ ràng buộc UNIQUE và thêm ô chọn kênh, không phải đổi cấu trúc dữ liệu.
- Hồ sơ kênh khác với "AI" (notebook): AI là kiến thức để trả lời khách, còn hồ sơ là giọng và phong cách khi làm video. Hồ sơ trỏ tới một notebook để lấy kiến thức (giá, khoá học). Mặc định là notebook đang nối với Fanpage.

### 3.3. Các bước có khuôn thay vì một cuộc chat dài

Trợ lý chat hiện tại (`planner_turn`) hợp với việc nhờ vặt ("dời lịch tuần này sang tuần sau"). Lộ trình 30 ngày và kịch bản cần nhiều ràng buộc hơn, nên mỗi bước là **một endpoint riêng**:
- Model trả về qua **một tool strict** với schema cố định. Planner đang làm đúng như vậy, nên tận dụng lại được `llm::send`, `log_usage`, cache prompt.
- **Code kiểm tra kết quả** (tỷ lệ trụ cột lệch không quá ±10%, không có 2 video liền nhau cùng trụ cột và cùng dạng, số video mỗi tuần không vượt sức quay, ngày giờ hợp lệ). Sai thì trả lỗi lại cho model sửa, tối đa 2 vòng, giống cách `apply()` đang trả `is_error`.
- **Trợ lý chat gộp vào trang Nội dung (đã chốt):** không còn là một trang riêng, mà là khung trò chuyện đi kèm mọi tab của trang Nội dung (mục 6). Trợ lý đọc hồ sơ kênh, lộ trình đang chạy và video đang mở, để những gì nó tạo cũng đúng giọng của kênh. Bộ công cụ của nó có thêm `create_plan` (gọi chung luồng tạo lộ trình), `update_profile_rule` (thêm hoặc bỏ quy tắc riêng, ví dụ "đừng nhắc giá trong video") và `record_results` (nhập số liệu bằng lời: "video lốp xe được 358 view, 3 inbox"). Như vậy người không thích bấm từng bước vẫn nhắn được, còn bên dưới vẫn chạy cùng một luồng có kiểm tra.

### 3.4. Mức sẵn sàng tính bằng quy tắc, AI chỉ giải thích

Xếp "Xây nền / Xây niềm tin / Đẩy tuyển sinh" bằng **ngưỡng trong gói ngành**, chạy bằng code. Cách này minh bạch, giải thích được và không tốn token. Sau đó AI viết 3–4 câu nhận xét: mục tiêu 3 tháng có hợp mức hiện tại không, và nên đi thế nào. Ngưỡng tạm đề xuất (chỉnh lại khi có dữ liệu thật):

| Mức | Dấu hiệu (ví dụ) | Tỷ lệ gợi ý | Video/tuần gợi ý |
|---|---|---|---|
| Xây nền | Dưới 1.000 người theo dõi, hoặc trung bình dưới 500 view, hoặc đăng dưới 2 bài/tuần | Mẹo, kiến thức 40%; làm quen, hậu trường 30%; giải đáp 20%; tuyển sinh 10% | 3 |
| Xây niềm tin | Trung bình từ 500 view trở lên, đăng đều, nhưng dưới 10 inbox/tháng từ content | Chuyên môn 30%; học viên 25%; giải đáp 25%; hậu trường, tuyển sinh 20% | 4 |
| Đẩy tuyển sinh | Trung bình từ 2.000 view trở lên và từ 10 inbox/tháng trở lên | Ưu đãi, chiến dịch 30%; học viên 25%; giải đáp 25%; chuyên môn 20% | 5 |

Số video gợi ý **không bao giờ vượt quá số thầy nói quay được**. Thầy vẫn có thể giữ mục tiêu ban đầu; hệ thống chỉ ghi chú, không chặn. Không câu nào hứa số học viên.

### 3.5. Phân tích nội dung cũ: bản test làm cách rẻ trước

- **Dán text:** caption, lời thoại hoặc link kèm mô tả của 3–5 bài cũ. AI đọc rồi rút ra giọng, hook, cấu trúc.
- **Kéo bài từ Fanpage đã kết nối:** đã thử thật với `thaybang` và chạy được, không cần xin thêm quyền (mục 3.8). Đây là cách chính: shop không phải dán tay.
- **Tải video cũ lên để phân tích lời nói:** không làm trong bản test (đã chốt).
- Không cào TikTok trong bản test (xem mục 8).

### 3.6. Rào chắn hai lớp

1. **Code kiểm cứng** (`guard.rs`, không tốn token, chạy mỗi khi lưu kịch bản):
   - Cụm từ cấm trong `guards` của gói ngành.
   - **Kiểm số tiền:** lấy mọi con số kiểu tiền trong kịch bản (`4,5 triệu`, `500k`, `12.000.000đ`), so với các số có trong chiến dịch đang gắn và trong kho tri thức. Số không có nguồn thì **chặn duyệt** và gợi ý thay bằng `[giá]`.
   - Hạn ưu đãi trong kịch bản phải khớp ngày của chiến dịch.
2. **AI kiểm mềm** (model rẻ, 1 lần gọi cho mỗi kịch bản): đánh dấu những cảnh nói về luật, mức phạt, hạng bằng hay quy trình thi, những cảnh có hình học viên (cần học viên đồng ý, vì hình ảnh là dữ liệu cá nhân) và lời hứa ngầm ("học là đậu"). Kết quả là danh sách cảnh báo gắn vào từng cảnh.
3. **Duyệt:** kịch bản chỉ chuyển sang "đã duyệt" khi lỗi cứng bằng 0 và mọi cảnh báo mềm đã được thầy tick "đã kiểm". Ai tick và lúc nào đều được lưu lại.

Lý do luật giao thông phải có người duyệt: luật thay đổi (Luật Trật tự, an toàn giao thông đường bộ 2024 đã đổi cách chia hạng bằng), trong khi AI có thể nhớ quy định cũ.

### 3.7. Vòng học: học có kiểm soát, thầy thấy được

- **Ghi mọi lần sửa:** sửa tay (lưu bản trước và sau), sửa bằng lệnh (lưu câu lệnh) và đổi mẫu.
- **Rút kinh nghiệm định kỳ:** sau khoảng 5 lần sửa mới, AI tóm thành vài "điều đã học" (ví dụ "thầy luôn bỏ đoạn nói giá ở cảnh mở đầu", "thầy thích hook dạng câu hỏi"). Cách làm giống `rag::remember()`.
- "Điều đã học" **hiện trong hồ sơ kênh**, thầy xoá hay sửa được. AI không lặng lẽ tự đổi phong cách.
- **Kết quả sau đăng:** thầy nhập view, tương tác, inbox và khách tiềm năng cho từng video (vài ô số, nhập trên điện thoại). Khi đủ từ 6 video có số liệu, nút "Nhận đề xuất" so sánh theo trụ cột, dạng video và hook, rồi gợi ý chỉnh các video sắp tới. Thầy bấm "Áp dụng" thì mới đổi lộ trình.
- **Với video đăng trên Fanpage đã kết nối, số liệu tự cập nhật** (mục 3.8): mỗi ngày kéo view, cảm xúc, bình luận và chia sẻ. Thầy chỉ phải nhập tay số liệu TikTok và YouTube. Inbox và khách tiềm năng lấy từ chính hệ thống (bảng `conversations`, `leads`).

### 3.8. Đã thử với khách `thaybang`: Fanpage cho lấy được gì

Thử ngày 14/12/2026, chỉ đọc, bằng Page token đã lưu khi kết nối (Page "Dạy lái xe Hoàng Bằng", id 1493968883792234), Graph API v23.0.

**Lấy được, không cần xin thêm quyền:**

| Dữ liệu | Thực tế với thaybang | Dùng vào |
|---|---|---|
| Tên, giới thiệu, danh mục của Page | "Giáo viên dạy lái xe thuộc Trung tâm GDNN Sao Việt" | Điền sẵn nhân vật và định vị |
| Số người theo dõi | 100 | Xếp mức sẵn sàng |
| Toàn bộ bài đã đăng: ngày, nội dung đầy đủ, loại bài, link | 11 bài từ 25/11 tới 12/12 (khoảng 4 bài/tuần) | Phân tích giọng, chủ đề, tần suất |
| Cảm xúc, bình luận, chia sẻ của từng bài | Cao nhất: khai giảng BSK55 (24 cảm xúc, 4 bình luận), nhận giáo viên thực hành (22 cảm xúc, 7 bình luận, 2 chia sẻ) | Bài nào được quan tâm |
| Reels: thời lượng và **lượt xem** | 5 reels, 25–87 giây, 79–467 view, trung bình khoảng 270 view | View trung bình, vòng học |
| Inbox và khách tiềm năng (từ DB của mình) | 10 cuộc trò chuyện từ khi nối Page ngày 9/12, 3 khách tiềm năng | Inbox/tháng, nguồn khách |

**Lấy thêm được nhờ quyền `read_insights`** (kết nối lại lần hai ngày 14/12, đã kiểm tra chạy được):

| Mức | Chỉ số | Thực tế với thaybang |
|---|---|---|
| Page, theo ngày hoặc 28 ngày | `page_media_view`, `page_total_media_view_unique`, `page_post_engagements`, `page_follows`, `page_daily_follows_unique` | 28 ngày: 3.715 lượt xem nội dung, 1.580 người xem, 485 lượt tương tác |
| Bài | `post_media_view`, `post_total_media_view_unique`, `post_clicks`, `post_reactions_by_type_total` | Ví dụ một bài: 551 lượt xem, 323 người xem, 37 lượt bấm |
| Reels | `fb_reels_total_plays`, `post_video_avg_time_watched`, `post_video_view_time`, `fb_reels_replay_count`, `post_video_social_actions` | Bảng dưới |

| Reel | Dài | Lượt phát | Xem trung bình | Phát lại | Bình luận |
|---|---:|---:|---:|---:|---:|
| Khai giảng BDK51 | 25 giây | 79 | 7,8 giây (31%) | 17 | 0 |
| Mẹo kiểm tra lốp | 62 giây | 358 | 9,4 giây (15%) | 59 | 15 |
| Chuyện nghề dạy lái | 87 giây | 467 | 11,6 giây (13%) | 56 | 7 |
| Tuyển sinh các hạng | 50 giây | 316 | 7,2 giây (14%) | 43 | 2 |
| Liên hệ học lái | 28 giây | 139 | 8,4 giây (30%) | 30 | 8 |

**Điều rút ra cho kịch bản:** người xem chỉ ở lại trung bình **7–12 giây**, dù video dài 25–87 giây. Vì vậy:
- Hook 3 giây đầu và ý chính phải nằm trong khoảng 10 giây đầu.
- Kênh ở mức Xây nền nên ưu tiên video 20–40 giây.
- Thông tin tuyển sinh không nên để cuối video dài.

Đây là chỉ số chính cho vòng học: **thời gian xem trung bình và tỷ lệ xem hết**, không chỉ lượt xem.

**Vẫn không có:** lượt hiển thị theo kiểu cũ (`post_impressions_unique` đã bị Meta bỏ, thay bằng `*_media_view`). Thông tin người xem (tuổi, giới tính, nơi ở) không làm, như đã ghi ở phần Báo cáo.

**Quyền mới cũng có `publish_video`:** về sau có thể đăng Reels thẳng từ lịch nội dung lên Fanpage (PHUONG-AN-VIDEO.md, bước 5). Việc này ngoài phạm vi bản test.
- TikTok và YouTube của thầy (nếu có): thầy tự nhập con số.
- Số liệu trước ngày nối Page: Messenger chỉ có từ 9/12 nên inbox mấy tháng trước phải hỏi thầy.

**Đọc nhanh từ dữ liệu (để minh hoạ, 5 video chưa đủ để kết luận):**
- Theo ngưỡng ở mục 3.4, kênh đang ở mức **Xây nền** (100 người theo dõi, khoảng 270 view/video), dù thầy đăng đều.
- Video kể chuyện nghề ("Làm nghề đào tạo lái xe, tôi hiểu rằng…", 467 view) và video mẹo kiểm tra lốp (358 view) được xem nhiều hơn video chỉ kêu gọi đăng ký (139 view). Kết quả này khớp với tỷ lệ gợi ý cho mức Xây nền: nhiều mẹo và chuyện nghề, ít tuyển sinh.
- Các bài đăng nói tới hạng **C1 và C**, nhưng kho kiến thức của AI mới có A1, A, B. Muốn viết kịch bản tuyển sinh C1 và C thì thầy phải bổ sung giá và thủ tục trước. Rào chắn giá (mục 3.6) sẽ chặn nếu AI tự điền giá.

**Một lưu ý vận hành:** Facebook cho Page token "không hết hạn", nhưng quyền đọc dữ liệu hết hạn sau 90 ngày nếu người dùng không đăng nhập lại. Với thaybang, hạn này rơi vào khoảng 9/3/2027. Cần nhắc shop "kết nối lại Facebook" trước hạn (dùng `notify.rs`), và đây cũng là việc nên làm cho Messenger và bình luận.

**Việc cần làm trong code:** module `fbsync` trong `brand.rs`:
- Kéo Page info, `published_posts` (tối đa 50 bài gần nhất) và `video_reels` kèm `views`.
- Lưu vào bảng `channel_posts` (id bài, ngày, nội dung, loại, thời lượng, view, cảm xúc, bình luận, chia sẻ, lần cập nhật).
- Chạy khi tạo hồ sơ, sau đó mỗi ngày một lần cho các bài trong 30 ngày gần nhất.
- Video đăng từ lịch nội dung được nối với bài trên Page: tự khớp theo caption và ngày đăng, hoặc thầy chọn tay. Nhờ vậy `content_results` tự có số liệu.

---

## 4. Dữ liệu (migration `0019_brand_and_content_plan.sql`)

Theo quy ước của repo: tạo file migration mới, không sửa migration cũ, và mọi bảng đều có `tenant_id`.

```sql
-- Hồ sơ phong cách kênh. Bản test: mỗi shop đúng một hồ sơ (UNIQUE tenant_id).
brand_profiles (
  id, tenant_id UNIQUE, notebook_id NULL,   -- AI có kiến thức dùng cho kênh này
  page_id text NULL,                         -- Fanpage đã nối để tự lấy bài và số liệu
  name,                                      -- "Thầy Hùng - TikTok"
  industry text,                             -- 'lai-xe' | 'chung'
  primary_style text, secondary_style text NULL,
  profile jsonb,                             -- xem cấu trúc bên dưới
  channel jsonb,                             -- hiện trạng: nền tảng, follower, view TB, tần suất, inbox, nguồn khách, mục tiêu 3 tháng
  stage text CHECK (stage IN ('foundation','trust','convert')) NULL,
  status text CHECK (status IN ('draft','confirmed')),
  learned jsonb DEFAULT '[]',                -- "điều đã học", thầy sửa được
  version int, created_at, updated_at
)
brand_profile_versions (id, profile_id, version, profile jsonb, changed_by, note, created_at)

-- Chế độ A: chiến dịch và ưu đãi. Nguồn duy nhất cho giá trong kịch bản.
content_campaigns (
  id, tenant_id, profile_id NULL, code text UNIQUE per tenant,  -- mã chiến dịch, sau này Bot Sale dùng chung
  name, offer text, applies_to text,         -- hạng bằng hoặc dịch vụ
  prices jsonb,                              -- [{label, amount_vnd}]
  gifts text, conditions text, starts_on date, ends_on date,
  goal text CHECK (goal IN ('inbox','leads','awareness')), created_at, updated_at
)

-- Chế độ B: tệp khách của shop (copy từ mẫu của gói ngành rồi sửa).
audience_segments (id, tenant_id, name, pains jsonb, needs jsonb, questions jsonb, barriers jsonb, created_at, updated_at)

-- Lộ trình: một lần lập kế hoạch 7, 14 hoặc 30 ngày.
content_plans (
  id, tenant_id, profile_id, mode text CHECK (mode IN ('campaign','audience','brand')),
  campaign_id NULL, segment_id NULL, days int CHECK (days IN (7,14,30)), per_week int,
  focus text, mix jsonb, rationale text, status text CHECK (status IN ('draft','approved','archived')),
  created_by, created_at, updated_at
)

-- Mẫu content do shop lưu thêm (mẫu gốc nằm trong gói ngành).
content_templates (id, tenant_id, industry, name, formula jsonb, origin text CHECK (origin IN ('approved_script','owner')), item_id NULL, created_at)

-- Lịch sử sửa kịch bản, nguyên liệu cho vòng học.
script_revisions (id, tenant_id, item_id, kind text CHECK (kind IN ('owner_edit','ai_instruction','template_swap','regenerate')),
  instruction text, before jsonb, after jsonb, user_id, created_at, learned_at NULL)

-- Bài trên Fanpage, kéo về qua Graph API (mục 3.8). Cập nhật số liệu mỗi ngày.
channel_posts (tenant_id, page_id, post_id, video_id NULL, created_time, message, status_type, length_seconds NULL,
  views NULL, reactions, comments, shares, item_id NULL,  -- video trong lịch mà bài này là bản đăng
  fetched_at, PRIMARY KEY (page_id, post_id))

-- Kết quả sau đăng; mỗi lần cập nhật là một dòng.
content_results (id, tenant_id, item_id, platform, source text CHECK (source IN ('manual','facebook')),
  measured_at, views, likes, comments, shares, saves, inbox, leads, note, created_by, created_at)

-- Thêm cột vào content_items (giữ nguyên các cột cũ để lịch, nhắc lịch và studio dựng không bị ảnh hưởng)
ALTER TABLE content_items ADD
  profile_id NULL, plan_id NULL, campaign_id NULL, segment_id NULL,
  goal text NULL CHECK (goal IN ('brand','engage','enroll')),
  pillar text NOT NULL DEFAULT '', difficulty smallint NULL,          -- 1 dễ … 3 khó
  template_ids text[] DEFAULT '{}',                                    -- tối đa 2
  series_key text NULL, series_order int NULL,
  script_status text DEFAULT 'draft' CHECK (script_status IN ('draft','review','approved')),
  checks jsonb DEFAULT '{}',                                           -- kết quả rào chắn và các tick của thầy
  approved_by NULL, approved_at NULL;
```

**Cấu trúc `profile` (JSON):** `character` (tên, nghề, kinh nghiệm, thế mạnh, khu vực), `positioning` (điểm khác biệt, khách mục tiêu, 3–5 yếu tố riêng), `voice` (xưng hô, độ thân mật, độ hài hước, từ hay dùng, từ tránh), `structure` (kiểu hook, nhịp, cách kết, CTA), `visual` (logo, màu, font phụ đề, cách quay, kiểu dựng), `pillars` ([{name, share}], tổng 100), `rules` ({must[], never[]}), `examples` (id các kịch bản đã duyệt, tối đa 5).

**Trạng thái của video:** giữ cột `status` cũ (ý tưởng → chờ quay → đã quay → đã dựng → đã đăng) cho lịch và nhắc lịch, thêm cột `script_status` cho việc duyệt kịch bản. "Kho content" trong brief là một bộ lọc kết hợp hai cột này, không cần bảng mới.

**Kịch bản (`script`) mở rộng nhưng vẫn tương thích:** giữ các trường `hook`, `scenes[].shot/line/visual/seconds/tip`, `cta`, `caption`, `hashtags`, `music`, `duration_seconds` và `shooting_notes`, vì `video-worker` đang đọc chúng qua `.get()`. Thêm:
- Mỗi cảnh có thêm `angle` (góc máy), `location` (địa điểm), `props` (đạo cụ) và `framing` (bố trí khung hình).
- Ở mức kịch bản có thêm `goal`, `pillar`, `audience`, `posting` ({platforms, suggested_time}), `campaign_code` và `warnings[]`.

Trường thêm vào không làm hỏng `video-worker`, nhưng vẫn cần chạy lại `video-worker/tests` để chắc chắn.

---

## 5. Luồng AI và endpoint

Mọi endpoint lọc theo `tenant_id`, dùng extractor `User` và trả `AppError` giống `content.rs`. Các lượt AI đều ghi `ai_usage` với tên tính năng riêng để quản trị theo dõi chi phí, nhưng không bị chặn theo hạn mức (mục 7). Vì mỗi shop chỉ có một hồ sơ, các endpoint hồ sơ dùng `/v1/brand-profile` (số ít, không cần id).

| Bước | Endpoint | AI làm gì | Model gợi ý |
|---|---|---|---|
| Thư viện | `GET /v1/library?industry=` | Không gọi AI | – |
| Hồ sơ: chọn phong cách | `POST /v1/brand-profile` {style, secondary?} | Không gọi AI: chép phong cách thành bản nháp hồ sơ | – |
| Hồ sơ: 5 câu hỏi | `POST /v1/brand-profile/suggest` {answers} | Code tính điểm để chọn phong cách; AI điền nháp nhân vật, giọng, trụ cột | `planner_model` |
| Kéo dữ liệu Fanpage | `POST /v1/brand-profile/sync` (và chạy nền mỗi ngày) | Không gọi AI: lấy Page info, bài, reels và số liệu vào `channel_posts` | – |
| Hồ sơ: phân tích nội dung cũ | `POST /v1/brand-profile/analyze` {texts[] hoặc post_ids[]} | Đọc 3–5 bài (mặc định là các bài nhiều tương tác nhất trên Fanpage), rút ra giọng, hook, cấu trúc, trụ cột; tự điền hiện trạng kênh | `planner_model` |
| Hiện trạng kênh | `PUT /v1/brand-profile/channel` | Code xếp mức; AI viết nhận xét | rẻ |
| Sửa, xác nhận hồ sơ | `PATCH /v1/brand-profile`, `POST /v1/brand-profile/confirm` | Không gọi AI; mỗi lần lưu thêm một version | – |
| Chiến dịch, tệp khách | `/v1/campaigns`, `/v1/segments` (CRUD) + `POST /v1/segments/{id}/analyze` | Phân tích nỗi lo và rào cản của tệp | rẻ |
| Lộ trình | `POST /v1/plans` {profile, mode, days, per_week, focus, campaign?, segment?, template_ids?} | Tạo N ý tưởng (tên, mục tiêu, trụ cột, dạng, mẫu, độ khó, series, ngày); code kiểm rồi cho sửa | `planner_model` |
| Sửa lộ trình | `PATCH /v1/plans/{id}/ideas`, `POST …/ideas/{n}/replace` | Thay một ý tưởng, các ý khác giữ nguyên | `planner_model` |
| Duyệt lộ trình | `POST /v1/plans/{id}/approve` | Không gọi AI: biến ý tưởng thành `content_items` có giờ quay và giờ đăng, rồi `notify::reschedule` | – |
| Phỏng vấn nhanh | `POST /v1/content/{id}/interview` | 2–3 câu hỏi kèm lựa chọn, riêng cho video này | rẻ |
| Viết kịch bản | `POST /v1/content/{id}/script` {answers, template_ids≤2} | Kịch bản đầy đủ + hướng dẫn quay, rồi chạy rào chắn | `planner_model` |
| Sửa bằng lệnh | `POST /v1/content/{id}/rewrite` (đã có; thêm ghi `script_revisions`) | Như hiện tại, có thêm hồ sơ kênh | `planner_model` |
| Duyệt kịch bản | `POST /v1/content/{id}/approve` {acknowledged: [warning ids]} | Không gọi AI; có thể lưu kịch bản làm mẫu | – |
| Kết quả | `POST /v1/content/{id}/results` | Không gọi AI | – |
| Đề xuất | `POST /v1/brand-profile/insights` | So kết quả theo trụ cột, dạng và hook, rồi gợi ý | `planner_model` |
| Học từ chỗ sửa | chạy nền sau khi lưu bản sửa thứ 5 | Tóm thành "điều đã học" | rẻ |

**Prompt** để trong `src/prompts/content_*.md` cho dễ đọc và sửa. Hồ sơ kênh và gói ngành đặt ở phần đầu system prompt kèm `cache_control`, giống phần kiến thức shop của planner, nên các lượt sau đọc từ cache và rẻ hơn.

**Module mới:** `brand.rs` (thư viện, hồ sơ, mức sẵn sàng, chiến dịch, tệp khách), `plan.rs` (lộ trình), `guard.rs` (rào chắn, có unit test). `content.rs` thêm phần phỏng vấn, viết, duyệt và kết quả. `main.rs` gộp thêm router như các module khác.

---

## 6. Màn hình (trong `web/index.html`)

**Gộp thành một trang "Nội dung" (đã chốt).** Trang "Lịch nội dung" hiện tại đổi tên thành "Nội dung". Bên trái là các tab, bên phải luôn có khung **Trợ lý nội dung** (chính là trợ lý chat cũ, đã mở rộng như mục 3.3). Trên điện thoại, trợ lý là một nút nổi mở ra khung chat. Trợ lý biết đang mở tab nào và video nào, nên "viết lại hook cho video này" hay "thêm 2 ý tưởng vào tuần 3" hiểu đúng ngữ cảnh.

Các tab:

1. **Kênh** *(mới)*:
   - Lần đầu: màn chọn cách bắt đầu, gồm 3 thẻ (Chọn phong cách, Trả lời 5 câu, Phân tích Fanpage). Shop đã nối Fanpage thì thẻ thứ ba được gợi ý trước và tự kéo bài về.
   - Sau đó: trang hồ sơ chia khối, khối nào cũng sửa được, kèm ô hiện trạng kênh với nhãn mức sẵn sàng, mục "Điều AI đã học", lịch sử phiên bản và nút "Xác nhận hồ sơ".
2. **Lộ trình** *(mới, dạng từng bước)*: chọn chế độ A, B hoặc C → nhập thông tin của chế độ đó → chọn tối đa 2 mẫu từ thư viện (mỗi mẫu có nhãn "Mẫu Halocom soạn") hoặc "Để AI tự chọn" → chọn 7, 14 hay 30 ngày và số video/tuần → **bảng ý tưởng**: xem theo tuần, mỗi thẻ có trụ cột (màu), mục tiêu, độ khó, series; kéo để đổi thứ tự, có nút thay, xoá, thêm → "Duyệt lộ trình".
3. **Lịch** *(đã có)*: xem theo tháng hoặc danh sách như hiện tại, thêm chế độ xem "Kho content" lọc theo nháp, đã duyệt, đã quay, đã đăng.
4. **Hiệu quả** *(mới)*: bảng các video đã đăng kèm số liệu (tự lấy từ Fanpage, nhập tay cho TikTok/YouTube), tổng theo trụ cột, và nút "Nhận đề xuất".

**Chi tiết video** (nâng cấp hộp thoại hiện có, mở từ tab nào cũng được):
- Các tab con: Kịch bản, Hướng dẫn quay, Kiểm tra, Kết quả.
- Tab Kịch bản có phỏng vấn nhanh, đổi mẫu, sửa bằng lệnh và sửa tay. Tab Kiểm tra liệt kê cảnh báo kèm ô tick.
- Nút "Duyệt kịch bản" chỉ bấm được khi đã qua rào chắn. Nút "Quay & dựng" mở studio có sẵn.

Giữ nguyên quy ước của file: chữ tiếng Việt, dùng helper `h()`, chạy được trên điện thoại (thầy thường mở trên điện thoại).

---

## 7. Chi phí (không đặt hạn mức)

Ước tính với `planner_model` hiện tại (Opus 5.5, 4/20 USD cho mỗi triệu token vào/ra) và phần đầu prompt được cache. Cần đo lại khi làm xong, như đã làm với phần dựng video ở mục 12 của PHUONG-AN-VIDEO.md.

| Việc | Token (vào / ra, ước tính) | Khoảng USD |
|---|---|---|
| Tạo hồ sơ từ 5 câu hoặc từ bài cũ | 8k / 3k | 0,09 |
| Lộ trình 30 ngày (khoảng 15–20 ý tưởng) | 15k / 6k | 0,18 |
| Phỏng vấn nhanh (model rẻ) | 6k / 0,5k | dưới 0,01 |
| Một kịch bản đầy đủ | 15k / 4k | 0,12 |
| AI kiểm rào chắn (model rẻ) | 5k / 0,5k | dưới 0,01 |
| Đề xuất từ kết quả | 10k / 2k | 0,08 |

Một kênh làm 16 video mỗi tháng (1 lộ trình, 16 kịch bản, khoảng 10 lần sửa) tốn khoảng **2,5–3,5 USD/tháng** tiền AI.

**Hạn mức (đã chốt): không tính.**
- Các tính năng mới không đếm vào `content_ai_monthly_limit` và không chặn theo tháng.
- Mọi lượt AI vẫn ghi `ai_usage` (tên tính năng: `profile`, `plan`, `script`, `check`, `insight`, `learn`) để quản trị xem mỗi shop tốn bao nhiêu. Thẻ "AI tháng này" ở trang Nội dung chỉ hiện chi phí, bỏ thanh "x / y lượt". Có thể thêm một bảng theo shop trong Quản trị.
- Chỉ giữ giới hạn theo giờ (`state.allow`, khoảng 60 lượt/giờ/shop) làm lưới an toàn, phòng giao diện lỗi gọi lặp mãi. Giới hạn này không phải để tính tiền.
- Khi bán theo gói thì bật lại hạn mức: hàm đếm đã có sẵn, chỉ cần thêm tên tính năng.

---

## 8. Phần để bản sau: đã tìm hiểu sơ bộ

- **Tìm video thật (Hình thức 1):**
  - YouTube Data API có tìm kiếm chính thức và cho xem số view, nên làm được nhanh, nhưng hạn mức thấp.
  - TikTok: Research API chỉ cấp cho nghiên cứu, không cấp cho sản phẩm thương mại. Còn lại là cào dữ liệu qua dịch vụ bên thứ ba như Apify, vốn rủi ro về điều khoản và hay hỏng.
  - Facebook không có API tìm video công khai.
  - Kết luận: làm YouTube trước. Ở mọi nơi đều phải hiện nguồn thật, đúng như brief yêu cầu.
- **Nối Bot Sale:** `content_campaigns.code` đã có từ bản test.
  - Link m.me có tham số `ref=<mã chiến dịch>`, nên Messenger báo lại tin nhắn đến từ chiến dịch nào.
  - Lead và đơn hàng có thể gắn mã này, và Bot Sale đọc chính ưu đãi đó để trả lời khớp với video.
- **AI Edit theo hồ sơ:** truyền `profile.visual` (logo, màu, font phụ đề, kiểu dựng) vào `video_jobs.options` để `video-worker` dựng đúng nhận diện của kênh.
- **So sánh giữa các khách:** khi đã có `content_results` của nhiều shop cùng ngành thì tính điểm chuẩn ẩn danh (ví dụ view trung vị theo trụ cột). Chỉ hiện số tổng hợp, không lộ shop nào.

---

## 9. Lộ trình làm

| Giai đoạn | Việc | Thời gian (1 người) | Xong khi |
|---|---|---|---|
| **0. Soạn gói ngành** | Viết `lai-xe.json`: 8 phong cách, khoảng 8 trụ cột, 5 tệp khách, 20–30 mẫu, 5 câu hỏi, danh sách rào chắn, ngưỡng mức sẵn sàng. AI viết nháp, lấy cả bài thật của thaybang làm chất liệu; **thầy Bằng (thaybang) đọc và góp ý** phần phong cách, mẫu và rào chắn. | 1 tuần (song song với GĐ1) | Thầy Bằng và người phụ trách brief đồng ý |
| **1. Kênh + kéo Fanpage** | Migration 0019, `brand.rs` (hồ sơ, đồng bộ Fanpage vào `channel_posts`), 3 cách bắt đầu, mức sẵn sàng, phiên bản; trang "Nội dung" có tab Kênh; trợ lý chat chuyển vào trang này và đọc hồ sơ | 1,5–2 tuần | Hồ sơ của thaybang tự điền từ 11 bài trên Fanpage, thầy chỉ sửa và xác nhận |
| **2. Lộ trình + 3 chế độ** | `plan.rs`, chiến dịch, tệp khách, bảng ý tưởng, kiểm tỷ lệ và xen kẽ, duyệt thành lịch, công cụ `create_plan` cho trợ lý | 1,5–2 tuần | Lộ trình 30 ngày cho thaybang đúng tỷ lệ ±10%, không có 2 video liền nhau cùng dạng |
| **3. Kịch bản v2 + rào chắn** | Phỏng vấn nhanh, chọn mẫu, script mở rộng, `guard.rs` + AI kiểm, duyệt, ghi lịch sử sửa, lưu làm mẫu | 2 tuần | Các ca thử rào chắn ở mục 10 đều đạt |
| **4. Vòng học** | Số liệu Fanpage tự cập nhật và nối với video trong lịch, nhập tay cho nền tảng khác, đề xuất, "điều đã học" | 1 tuần | Từ 6 video có số liệu ra được đề xuất hợp lý |

Tổng cộng khoảng **6–7 tuần**. Mỗi giai đoạn giao được riêng: xong GĐ1 thì thaybang đã có hồ sơ kênh, và trợ lý chat viết đúng giọng hơn.

---

## 10. Kiểm thử

- **Unit test** (theo quy ước repo, chỉ cho hàm thuần): bắt số tiền trong lời thoại, so số với chiến dịch, cụm từ cấm (có dấu, không dấu, viết tắt), xếp mức sẵn sàng, kiểm tỷ lệ và xen kẽ của lộ trình, tính điểm 5 câu hỏi.
- **Eval hành vi:** thêm `evals/content_scenarios.json`. Ví dụ:
  - Kịch bản chế độ A phải chứa đúng giá của chiến dịch.
  - Không có "cam kết đậu".
  - Video tệp "người sợ lái" phải nói tới nỗi sợ.
  - Lộ trình mức "Xây nền" có tỷ lệ tuyển sinh từ 10% trở xuống.
  - Hỏi về mức phạt thì phải có cảnh báo "cần người duyệt".
- **Chạy lại `video-worker/tests`** với kịch bản mới để chắc studio dựng vẫn chạy.
- **Dùng thử thật với thaybang** trong 2–4 tuần. Đo:
  - Tỷ lệ kịch bản được duyệt mà không cần sửa, và số lần sửa trên mỗi video.
  - Thời gian từ ý tưởng tới kịch bản được duyệt.
  - View trung bình của video làm theo lộ trình, so với mức nền khoảng 270 view/video trước đó (mục 3.8).

---

## 11. Rủi ro

| Rủi ro | Cách xử lý |
|---|---|
| Kịch bản AI viết na ná nhau, "văn mẫu" | Mẫu và phong cách cụ thể, kịch bản mẫu đã duyệt làm ví dụ, kiểm xen kẽ dạng video, chỗ thầy sửa đưa ngược vào prompt |
| Sai luật giao thông hoặc quy trình thi | Rào chắn "cần người duyệt" bắt buộc; gói ngành ghi rõ ngày cập nhật quy định |
| Bịa giá hoặc ưu đãi | Giá chỉ lấy từ chiến dịch và kho tri thức; code chặn số không có nguồn |
| Thầy bỏ ngang vì phải nhập nhiều | Mọi thứ đều có giá trị mặc định; chọn phong cách có sẵn chỉ mất 1 phút; số liệu kênh không bắt buộc |
| Gói ngành chất lượng kém thì cả tính năng kém | GĐ0 cần người trong nghề, không để AI tự viết rồi dùng luôn |
| "Điều đã học" làm lệch phong cách | Hiện ra để thầy sửa; không tự đổi phần hồ sơ đã xác nhận |
| Tốn token (không có hạn mức chặn) | Cache phần đầu prompt; việc nhẹ dùng model rẻ; quản trị xem chi phí theo shop trong `ai_usage`, và bật lại hạn mức khi bán theo gói |

---

## 12. Đã chốt (14/12/2026)

| Câu hỏi | Quyết định | Ảnh hưởng tới phương án |
|---|---|---|
| Phạm vi ngành | Bộ máy chung, nạp gói lái xe trước | Mục 3.1 giữ nguyên |
| Số hồ sơ mỗi shop | Tạm thời chỉ 1 | `UNIQUE (tenant_id)`, endpoint số ít, không có chỗ chọn kênh (mục 3.2) |
| Khách thử | `thaybang` (Dạy lái xe Hoàng Bằng), đã nối Fanpage | Đọc thử Fanpage được (mục 3.8); thầy Bằng góp ý gói ngành ở GĐ0 |
| Phân tích video cũ tải lên | Chưa làm | Chỉ dán text và kéo bài từ Fanpage (mục 3.5) |
| Hạn mức | Không tính, chỉ ghi lại để quản lý chi phí | Mục 7 |
| Trợ lý chat | Gộp vào trang Nội dung | Mục 3.3 và 6 |

**Chốt thêm (14/12/2026):**

| Câu hỏi | Quyết định |
|---|---|
| Kênh khác của thầy Bằng | Có TikTok và Zalo nhưng sẽ liên kết sau. Bản test chỉ tổng hợp từ Fanpage. Cột `platform` trong `content_results` và `channel_posts` đã có sẵn chỗ cho nền tảng khác. |
| Thông tin còn thiếu (ví dụ giá, thủ tục hạng C1 và C) | Tài khoản thaybang tự nhập nếu có. Không có thì coi như chưa có thông tin: AI không được tự điền, mà viết né hoặc để chỗ trống `[giá]`, và rào chắn chặn mọi con số không có nguồn. Hệ thống không bắt buộc thầy phải nhập. |
| Quyền `read_insights` | **Đã có.** Kết nối lại lần hai ngày 14/12; token Page của thaybang có `read_insights` (và `publish_video`). Đã đọc được số liệu ở mục 3.8. |

**Ghi chú kỹ thuật:**
- Quyền được cấp theo cấu hình Facebook Login for Business (`fb_login_config_id` = `1218134320538546` trong Cài đặt hệ thống), không theo `SCOPES` trong `src/facebook.rs`.
- Nên thêm `read_insights` vào `SCOPES` để hai cách đăng nhập khớp nhau.
- Shop bên ngoài (không có vai trò trong app) chỉ nhận được quyền này sau khi Meta duyệt app (App Review).
- Shop đã kết nối từ trước phải kết nối lại mới có quyền này. Code phải chịu được việc thiếu quyền: khi đó chỉ lấy lượt xem, cảm xúc và bình luận như mức cơ bản, không báo lỗi.

## 13. Đã triển khai (14/12/2026)

Đã làm đủ các bước 1–4 của brief cho Facebook. TikTok và Zalo để bản sau.

| Phần | Ở đâu | Ghi chú |
|---|---|---|
| Gói ngành `lai-xe` (8 phong cách, trụ cột, ngưỡng giai đoạn, mẫu, 5 câu hỏi, rào chắn) và gói `chung` | `src/library/*.json`, `src/library.rs` | Nạp lúc build. Halocom sửa file, shop không sửa. |
| Gọi AI có khuôn JSON, ghi chi phí | `src/ai.rs` | Model chính (`PLANNER_MODEL`) và model nhanh (`CONTENT_FAST_MODEL`). Không có hạn mức tháng, chỉ chặn 60 lượt/giờ/shop. |
| Hồ sơ kênh: 3 cách bắt đầu, đọc Fanpage, giai đoạn, phiên bản, AI học từ bản sửa, nhận xét hiệu quả | `src/brand.rs` | Có `read_insights` thì lấy thêm người xem, thời gian xem, tin nhắn; không có thì vẫn chạy. Tự đọc lại sau mỗi 15 phút. |
| Lộ trình 7/14/30 ngày, 3 hướng, kiểm tra tỷ lệ trụ cột và thứ tự, xếp giờ quay theo buổi | `src/plan.rs` | Duyệt thì tạo video và nhắc lịch. |
| Rào chắn: cụm từ của ngành, số tiền và ngày không có nguồn, AI đọc lại | `src/guard.rs` | Lỗi chặn không cho duyệt; câu trích chỉ đúng cảnh và phần. |
| Viết kịch bản: hỏi nhanh, mẫu, chi tiết quay từng cảnh | `src/content.rs` | Lỗi chặn được gửi lại cho AI sửa trước khi lưu. |
| Màn hình | `web/index.html`, mục **Nội dung** | 5 thẻ và trợ lý bên phải; có giao diện điện thoại. |

**Đã chạy thử trên tài khoản `thaybang`** (Fanpage "Dạy lái xe Hoàng Bằng"):
- Đọc được 11 bài và reel, kèm số liệu. Kênh được xếp giai đoạn **Xây nền** (100 người theo dõi, trung bình 272 lượt xem mỗi video).
- Hồ sơ AI soạn bám đúng bài cũ.
- Lộ trình 14 ngày, 6 video: số liệu khớp kiến thức; kịch bản đầy đủ, có hướng dẫn quay.
- Rào chắn chặn đúng "bao đậu" và giá "450.000đ" không có nguồn.
- Phần nhận xét hiệu quả nêu đúng điểm yếu: video dài 50–87 giây nhưng người xem chỉ xem 7–12 giây.

Sau khi thử, đã xoá lộ trình, các video, nhắc lịch, "AI đã học" và các số do người thử tự nhập. Hồ sơ AI soạn từ Fanpage và nhận xét hiệu quả được giữ lại ở trạng thái **nháp**.

**Việc còn lại phía thầy Bằng:**
1. Đọc và sửa hồ sơ kênh, nhập mục tiêu 3 tháng và số video quay được mỗi tuần, rồi bấm Xác nhận.
2. Nếu muốn làm video về hạng C1 và C, nhập học phí và thủ tục vào Kiến thức. Chưa nhập thì AI không nêu.
