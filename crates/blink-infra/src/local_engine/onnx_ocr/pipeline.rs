//! ORT OCR pipeline 封装（0.22.8-C / 0.22.8-F）。
//!
//! 封装 `oar_ocr::OAROCR` 的构建与推理调用，隔离 `ort` crate API
//! 的细节，使 executor 模块可以测试时替换为 fake pipeline。
//!
//! ## 设计铁则
//!
//! - **工作线程上构建**：`OAROCRBuilder::build()` 调用
//!   `ort::Session::builder().commit_from_file()`，这是同步阻塞操作，
//!   必须在专用工作线程上执行，不阻塞 tokio runtime。
//! - **Send but not Sync**：`OAROCR` 持有 ORT Session，ORT 内部
//!   不是 `Sync`。因此 pipeline 只能在专用工作线程上使用。
//! - **PNG → RGB → predict → text**：输入是 PNG bytes，
//!   pipeline 负责解码为 `image::RgbImage` 后执行推理。
//!
//! ## 三层契约（0.22.8-F）
//!
//! `map_oarocr_to_ocr_result` 遵循三层分离：
//!
//! | 层 | 字段 | 来源 | 用途 |
//! |---|---|---|---|
//! | **文本真源** | `OcrResult.text` | `TextRegion.text`（原文不可改写） | 文本插入 / 复制 |
//! | **语义单元** | `OcrResult.words` + `char_ranges` | 每个 region 一个 `OcrWord` | 行级 grouping / 阅读顺序 |
//! | **字符定位** | `OcrResult.char_boxes` | `TextRegion.word_boxes`（逐字符框） | 图片 hit-test / 高亮 |
//!
//! **关键修正**：`oar_ocr` 的 `word_boxes` 实际是**逐字符框**（CJK 和 Latin
//! 均为字符级），不应被映射为 `OcrWord`。旧映射将每个字符框当作一个 word，
//! 导致 `join_words_intra_line_with_gaps` 在 Latin 字符间插入空格
//! （如 `PP-OCRv6` → `P P - O C R v 6`）。
//!
//! 新映射策略：
//! 1. `region.text` → `OcrResult.text`（按行 `\n` 拼接，**不改写原文**）
//! 2. 每个 region → 一个 `OcrWord`（语义级 region token）+ 一个 `OcrLine`
//! 3. `region.word_boxes` → `OcrCharBox`（字符级定位框，含全局 char range）
//! 4. `char_ranges` 在 word 级生成，指向 `OcrResult.text` 中的 Rust char 范围
//!
//! ## 低置信度区域过滤（0.29.6）
//!
//! 映射前先按 [`ConfidenceFilter`] 丢弃低置信度区域——界面截图里的图标（按钮、徽标、
//! 行首的文件/状态图标）被误识成文字的主要形态。被丢弃的区域不占行号、不留空行。
//! 阈值随每次请求下发（[`OcrPipeline::set_confidence_filter`]），不在构建期固化。

use std::path::{Path, PathBuf};

use oar_ocr::oarocr::result::TextRegion;
use oar_ocr::processors::BoundingBox;

use crate::platform::ocr::types::{
    OcrCharBox, OcrLine, OcrRect, OcrResult, OcrWord,
};

/// 低置信度区域过滤阈值。
///
/// oar-ocr 的 `TextRegion.confidence` 是 CTC 解码后逐字符 argmax 概率的均值。
/// 图标被误识成 0–1 个字符时这个均值通常明显低于真实文字：10 张真实截图里
/// 19 个非空的纯图标区域按缺省阈值丢弃 15 个，107 行真实文字无一命中。
///
/// - `min_confidence`：多字符区域的下限。0.5 取 PaddleOCR 上游默认的 `drop_score`。
/// - `min_single_char_confidence`：恰好一个非空白字符的区域单独抬高。单字符区域的
///   均值就是该字符自身的概率，没有同行文字来稀释；图标单独成框时几乎都是这种形态。
///   0.8 到 0.94 之间语料里没有图标，再高会误伤真实文字（代码行号 `1` 是 0.82）。
///
/// 两个阈值都设为 0.0 即关闭过滤（见 [`ConfidenceFilter::DISABLED`]）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConfidenceFilter {
    /// 多字符区域的置信度下限。
    pub min_confidence: f32,
    /// 恰好一个非空白字符的区域置信度下限。
    pub min_single_char_confidence: f32,
}

impl Default for ConfidenceFilter {
    /// 生产缺省值——`OcrConfig` 两个阈值字段的 serde 缺省也跟随这里，不要另写一份。
    fn default() -> Self {
        Self {
            min_confidence: 0.5,
            min_single_char_confidence: 0.8,
        }
    }
}

impl ConfidenceFilter {
    /// 关闭过滤。
    pub const DISABLED: Self = Self {
        min_confidence: 0.0,
        min_single_char_confidence: 0.0,
    };

    /// 该区域是否因置信度不足而应丢弃。
    ///
    /// 没有非空白字符的区域与置信度缺失（`None`）的区域恒返回 `false`：前者由映射层
    /// 按空文本单独跳过，后者宁可保留也不误删。
    pub fn drops(&self, text: &str, confidence: Option<f32>) -> bool {
        let mut chars = text.chars().filter(|c| !c.is_whitespace());
        if chars.next().is_none() {
            return false;
        }
        let single = chars.next().is_none();
        let Some(confidence) = confidence else {
            return false;
        };
        let threshold = if single {
            self.min_single_char_confidence
        } else {
            self.min_confidence
        };
        confidence < threshold
    }
}

/// OCR pipeline trait——可替换为 fake 实现（测试用）。
pub trait OcrPipeline: Send + 'static {
    /// 执行 OCR 识别。
    ///
    /// 输入：PNG bytes（来自截图/capability）。
    /// 输出：`OcrResult`（与 WinRT/PaddleOCR 后端格式一致）。
    fn recognize(&mut self, png_data: &[u8]) -> Result<OcrResult, PipelineError>;

    /// 设置低置信度区域过滤阈值（0.29.6）。每次识别前按请求下发，默认空实现。
    fn set_confidence_filter(&mut self, _filter: ConfidenceFilter) {}
}

/// pipeline 错误。
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("图片解码失败: {0}")]
    Decode(String),
    #[error("OCR 推理失败: {0}")]
    Inference(String),
    #[error("Session 未构建")]
    NotBuilt,
}

/// 真实 ORT OCR pipeline——封装 `oar_ocr::OAROCR`。
pub struct OrtocrPipeline {
    /// OAROCR pipeline（持有 det + rec Session）。
    ocr: oar_ocr::oarocr::OAROCR,
    /// 低置信度区域过滤阈值；构建后为缺省值，每次识别前可按请求更新。
    filter: ConfidenceFilter,
}

impl OrtocrPipeline {
    /// 在当前线程上构建 pipeline。
    ///
    /// **必须在专用工作线程上调用**——会阻塞加载 DLL 和模型文件。
    pub fn build(
        det_model: impl AsRef<Path>,
        rec_model: impl AsRef<Path>,
        dict_path: impl AsRef<Path>,
        dll_path: impl AsRef<Path>,
        intra_op: u32,
        inter_op: u32,
    ) -> Result<Self, PipelineError> {
        tracing::info!(
            det = %det_model.as_ref().display(),
            rec = %rec_model.as_ref().display(),
            dict = %dict_path.as_ref().display(),
            dll = %dll_path.as_ref().display(),
            "构建 OrtocrPipeline"
        );

        // 1. 初始化 ORT（加载 DLL）
        // ort::init_from 是进程级 OnceLock——首次调用加载 DLL，
        // 后续调用返回已加载的 builder（commit() 返回 false）。
        match ort::init_from(dll_path.as_ref()) {
            Ok(builder) => {
                let committed = builder.commit();
                tracing::debug!(committed, "ORT init_from + commit");
            }
            Err(e) => {
                return Err(PipelineError::Inference(format!("ORT DLL 加载失败: {e}")));
            }
        }

        // 2. 构建 OrtSessionConfig
        use oar_ocr::core::config::{
            OrtExecutionProvider, OrtGraphOptimizationLevel, OrtSessionConfig,
        };

        let session_config = OrtSessionConfig::new()
            .with_intra_threads(intra_op as usize)
            .with_optimization_level(OrtGraphOptimizationLevel::Level1)
            .with_execution_providers(vec![OrtExecutionProvider::CPU]);

        // inter_op 设置（oar-ocr API 可能不支持，预留）
        let _ = inter_op;

        // 3. 构建 OAROCR pipeline
        let ocr = oar_ocr::oarocr::OAROCRBuilder::new(
            det_model.as_ref().to_str().unwrap_or(""),
            rec_model.as_ref().to_str().unwrap_or(""),
            dict_path.as_ref().to_str().unwrap_or(""),
        )
        .ort_session(session_config)
        .return_word_box(true)
        .build()
        .map_err(|e| PipelineError::Inference(format!("OAROCR build 失败: {e}")))?;

        tracing::info!("OrtocrPipeline 构建成功");

        Ok(Self {
            ocr,
            filter: ConfidenceFilter::default(),
        })
    }
}

impl OcrPipeline for OrtocrPipeline {
    fn recognize(&mut self, png_data: &[u8]) -> Result<OcrResult, PipelineError> {
        // 1. 解码 PNG → RgbImage
        let img = image::load_from_memory(png_data)
            .map_err(|e| PipelineError::Decode(format!("PNG 解码失败: {e}")))?
            .to_rgb8();

        // 2. 执行推理
        let results = self
            .ocr
            .predict(vec![img])
            .map_err(|e| PipelineError::Inference(format!("OCR predict 失败: {e}")))?;

        // 3. 映射为 OcrResult
        let result =
            results
                .into_iter()
                .next()
                .unwrap_or_else(|| oar_ocr::oarocr::result::OAROCRResult {
                    input_path: std::sync::Arc::from(""),
                    index: 0,
                    input_img: std::sync::Arc::new(image::ImageBuffer::new(1, 1)),
                    text_regions: vec![],
                    orientation_angle: None,
                    rectified_img: None,
                });

        map_oarocr_to_ocr_result(result, &self.filter)
    }

    fn set_confidence_filter(&mut self, filter: ConfidenceFilter) {
        self.filter = filter;
    }
}

/// 将 `oar_ocr` 的 `OAROCRResult` 映射为 Blink 的 `OcrResult`。
///
/// ## 三层契约（0.22.8-F）
///
/// ### 1. 文本真源：`region.text`
///
/// `OcrResult.text` = 所有保留下来的 region 的 `text` 用 `\n` 拼接（筛选见文末）。
/// **原文不可改写**——不执行 `split_whitespace`、不插入空格、不重排字符。
/// 这修复了旧映射将字符框当词框导致 `PP-OCRv6` 变成 `P P - O C R v 6` 的缺陷。
///
/// ### 2. 语义单元：`OcrWord` + `OcrLine`
///
/// 每个 `TextRegion` → 一个 `OcrWord`（region 级语义 token）+ 一个 `OcrLine`。
/// `OcrWord.text` = `region.text`（整行原文），`bounding_rect` = `region.bounding_box`。
/// `char_ranges[word_i]` = 该 region 在 `OcrResult.text` 中的 Rust char 范围。
///
/// ### 3. 字符定位：`OcrCharBox`
///
/// `region.word_boxes` 实际是**逐字符框**（oar-ocr 语义：CJK 和 Latin 均为字符级）。
/// 映射为 `OcrCharBox`（不伪装成 `OcrWord`），含全局 char range
/// （`char_start` / `char_end` 相对于 `OcrResult.text`）。
///
/// **降级**：当字符数 ≠ `word_boxes` 数量时，不生成 `char_boxes`，
/// 退化为纯 region 级映射（前端回退到 `words` hit-test）。
///
/// ## 区域筛选（0.29.6）
///
/// 进映射前先筛一遍：无文本 / 空白文本的区域跳过，置信度不足的区域按
/// [`ConfidenceFilter`] 丢弃。行号、词索引、全文字符偏移都按筛选后的顺序编，
/// 被丢弃的区域不占行号、不留空行。保留下来的区域文本仍是原文，不改写。
pub(super) fn map_oarocr_to_ocr_result(
    result: oar_ocr::oarocr::result::OAROCRResult,
    filter: &ConfidenceFilter,
) -> Result<OcrResult, PipelineError> {
    let mut text_parts: Vec<String> = Vec::new();
    let mut lines: Vec<OcrLine> = Vec::new();
    let mut words: Vec<OcrWord> = Vec::new();
    let mut char_boxes: Vec<OcrCharBox> = Vec::new();
    let mut char_ranges: Vec<(usize, usize)> = Vec::new();

    let mut kept: Vec<(&TextRegion, &str)> = Vec::new();
    let mut dropped_blank = 0usize;
    let mut dropped_low_confidence = 0usize;
    for region in &result.text_regions {
        // region.text = None → 识别失败/无文本，跳过
        let Some(text) = region.text.as_deref() else {
            continue;
        };
        if text.trim().is_empty() {
            dropped_blank += 1;
            continue;
        }
        if filter.drops(text, region.confidence) {
            dropped_low_confidence += 1;
            // 截图内容属用户数据，只在 TRACE 档记（与下方"OCR 识别正文"同口径）
            tracing::trace!(
                confidence = ?region.confidence,
                text = %text,
                "OCR 区域置信度不足，已丢弃"
            );
            continue;
        }
        kept.push((region, text));
    }

    // 全局 char offset（Rust 字符索引，追踪在 full_text 中的位置）
    let mut global_offset = 0usize;

    for (line_idx, (region, text)) in kept.iter().enumerate() {
        let line_text = text.to_string();
        let line_char_count = line_text.chars().count();

        text_parts.push(line_text.clone());

        // ── 语义层：一个 region → 一个 OcrWord + 一个 OcrLine ──
        let word_start = global_offset;
        let word_end = global_offset + line_char_count;
        let word_idx = words.len();

        let line_rect = bbox_to_ocr_rect(&region.bounding_box);

        words.push(OcrWord {
            text: line_text.clone(),
            bounding_rect: line_rect,
            line_index: line_idx,
        });

        char_ranges.push((word_start, word_end));

        lines.push(OcrLine {
            text: line_text,
            bounding_rect: line_rect,
            word_indices: vec![word_idx],
            // 字号折减由 coordinator mapping 层统一补（det unclip 语义）
            font_height: None,
        });

        // ── 字符层：word_boxes → OcrCharBox（逐字符对齐）──
        //
        // oar_ocr 的 word_boxes 语义：CJK 和 Latin 均为逐字符框。
        // 当字符数 == word_boxes 数量时，逐字符对齐生成 char_boxes。
        // 数量不一致时不生成 char_boxes（降级为纯 word 级）。
        if let Some(ref word_boxes) = region.word_boxes {
            let line_chars: Vec<char> = text.chars().collect();

            if line_chars.len() == word_boxes.len() {
                // 逐字符对齐
                for (char_index, (ch, wb)) in line_chars.iter().zip(word_boxes.iter()).enumerate() {
                    let char_len = ch.len_utf8();
                    let _ = char_len; // UTF-8 byte len not needed; we use char count
                    let char_start = global_offset + char_index;
                    char_boxes.push(OcrCharBox {
                        text: ch.to_string(),
                        bounding_rect: bbox_to_ocr_rect(wb),
                        line_index: line_idx,
                        char_start,
                        char_end: char_start + 1,
                    });
                }
            } else {
                // 数量不一致——记日志，不生成 char_boxes
                tracing::warn!(
                    line_index = line_idx,
                    char_count = line_chars.len(),
                    word_box_count = word_boxes.len(),
                    "字符数与 word_boxes 数量不一致，跳过 char_boxes 生成"
                );
            }
        }

        // 推进全局 offset：行文本 + 行间换行（最后一行后面没有换行）
        global_offset += line_char_count;
        if line_idx + 1 < kept.len() {
            global_offset += 1; // \n
        }
    }

    let full_text = text_parts.join("\n");
    let text_angle = result.orientation_angle.map(|a| a as f64);

    tracing::debug!(
        regions = result.text_regions.len(),
        lines = lines.len(),
        words = words.len(),
        char_boxes = char_boxes.len(),
        text_chars = full_text.chars().count(),
        dropped_blank,
        dropped_low_confidence,
        "map_oarocr_to_ocr_result 完成"
    );

    // oar_ocr 逐 batch 内部日志已恒压（logging.rs），识别正文改由 blink 自身在
    // TRACE 档受控记录——与 STT 转写正文（realtime_ws）同模式；换行走 Debug
    // 转义保单行，错字/漏字排查看这一条即可，无需放开引擎日志。
    tracing::trace!(
        chars = full_text.chars().count(),
        text = ?full_text,
        "OCR 识别正文（trace）"
    );

    Ok(OcrResult {
        backend_used: None,
        backend_fallback_reason: None,
        backend_degrade_hint: None,
        text: full_text,
        lines,
        words,
        text_angle,
        char_ranges,
        char_boxes,
    })
}

/// 将 `BoundingBox` 转换为 `OcrRect`。
pub(super) fn bbox_to_ocr_rect(bbox: &BoundingBox) -> OcrRect {
    let x_min = bbox.x_min().max(0.0) as i32;
    let y_min = bbox.y_min().max(0.0) as i32;
    let x_max = bbox.x_max().max(0.0) as i32;
    let y_max = bbox.y_max().max(0.0) as i32;
    OcrRect {
        x: x_min,
        y: y_min,
        w: (x_max - x_min).max(0) as u32,
        h: (y_max - y_min).max(0) as u32,
    }
}

/// Pipeline 配置——传递给工作线程用于构建 Session。
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub det_model: PathBuf,
    pub rec_model: PathBuf,
    pub dict_path: PathBuf,
    pub dll_path: PathBuf,
    pub intra_op: u32,
    pub inter_op: u32,
}
