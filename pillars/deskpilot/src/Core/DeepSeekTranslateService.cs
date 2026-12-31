using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace DeskPilot
{
    public class TranslateOptionItem
    {
        public string Code { get; set; }
        public string Label { get; set; }

        public TranslateOptionItem(string code, string label)
        {
            Code = code;
            Label = label;
        }
    }

    public class TextTranslateResult
    {
        public bool Success { get; set; }
        public string Error { get; set; }
        public string TranslatedText { get; set; }
        public string EffectiveTargetLang { get; set; }
        public string ModelUsed { get; set; }
        public long ElapsedMs { get; set; }
        public bool AutoFlipped { get; set; }
    }

    public class ScreenshotTranslateResult
    {
        public bool Success { get; set; }
        public string Error { get; set; }
        public string DetectedLang { get; set; }
        public string EffectiveTargetLang { get; set; }
        public string ModelUsed { get; set; }
        public string OriginalText { get; set; }
        public string TranslatedText { get; set; }
        public List<OcrTextBlock> Blocks { get; set; }
        public long OcrMs { get; set; }
        public long TranslateMs { get; set; }

        public ScreenshotTranslateResult()
        {
            Blocks = new List<OcrTextBlock>();
        }
    }

    /// <summary>
    /// High-accuracy DeepSeek translation service supporting:
    /// 1) Real-time SSE streaming text translation with domain/scene prompts and standard/advanced model tiers
    /// 2) Structured OCR-correction + block-aligned screenshot translation in a single context-aware call
    /// Zero external NuGet dependencies; credentials are never logged or exposed in error messages.
    /// </summary>
    public static class DeepSeekTranslateService
    {
        private static readonly HttpClient SharedHttp;

        static DeepSeekTranslateService()
        {
            // .NET 8 negotiates modern OS TLS 1.2/1.3 automatically via SocketsHttpHandler.

            SharedHttp = new HttpClient
            {
                Timeout = Timeout.InfiniteTimeSpan
            };
            SharedHttp.DefaultRequestHeaders.UserAgent.ParseAdd("DeskPilot-Translate/1.0");
        }

        public static readonly TranslateOptionItem[] SourceLanguages = new[]
        {
            new TranslateOptionItem("auto", "自动检测"),
            new TranslateOptionItem("tl", "菲律宾语 (Tagalog)"),
            new TranslateOptionItem("en", "英语"),
            new TranslateOptionItem("zh", "简体中文"),
            new TranslateOptionItem("zh-tw", "繁体中文"),
            new TranslateOptionItem("ms", "马来语"),
            new TranslateOptionItem("id", "印尼语"),
            new TranslateOptionItem("th", "泰语"),
            new TranslateOptionItem("vi", "越南语"),
            new TranslateOptionItem("ja", "日语"),
            new TranslateOptionItem("ko", "韩语"),
            new TranslateOptionItem("es", "西班牙语"),
            new TranslateOptionItem("pt", "葡萄牙语"),
            new TranslateOptionItem("fr", "法语"),
            new TranslateOptionItem("de", "德语"),
            new TranslateOptionItem("ru", "俄语"),
            new TranslateOptionItem("it", "意大利语"),
            new TranslateOptionItem("ar", "阿拉伯语"),
            new TranslateOptionItem("hi", "印地语"),
            new TranslateOptionItem("tr", "土耳其语"),
            new TranslateOptionItem("nl", "荷兰语"),
            new TranslateOptionItem("pl", "波兰语"),
            new TranslateOptionItem("my", "缅甸语"),
            new TranslateOptionItem("km", "高棉语")
        };

        public static readonly TranslateOptionItem[] TargetLanguages = new[]
        {
            new TranslateOptionItem("zh", "简体中文"),
            new TranslateOptionItem("tl", "菲律宾语 (Tagalog)"),
            new TranslateOptionItem("en", "英语"),
            new TranslateOptionItem("auto", "智能中英互译"),
            new TranslateOptionItem("zh-tw", "繁体中文"),
            new TranslateOptionItem("ms", "马来语"),
            new TranslateOptionItem("id", "印尼语"),
            new TranslateOptionItem("th", "泰语"),
            new TranslateOptionItem("vi", "越南语"),
            new TranslateOptionItem("ja", "日语"),
            new TranslateOptionItem("ko", "韩语"),
            new TranslateOptionItem("es", "西班牙语"),
            new TranslateOptionItem("pt", "葡萄牙语"),
            new TranslateOptionItem("fr", "法语"),
            new TranslateOptionItem("de", "德语"),
            new TranslateOptionItem("ru", "俄语"),
            new TranslateOptionItem("it", "意大利语"),
            new TranslateOptionItem("ar", "阿拉伯语"),
            new TranslateOptionItem("hi", "印地语"),
            new TranslateOptionItem("tr", "土耳其语"),
            new TranslateOptionItem("nl", "荷兰语"),
            new TranslateOptionItem("pl", "波兰语"),
            new TranslateOptionItem("my", "缅甸语"),
            new TranslateOptionItem("km", "高棉语")
        };

        public static readonly TranslateOptionItem[] Scenes = new[]
        {
            new TranslateOptionItem("general", "通用场景"),
            new TranslateOptionItem("tech", "编程技术"),
            new TranslateOptionItem("academic", "学术论文"),
            new TranslateOptionItem("business", "商务办公"),
            new TranslateOptionItem("gaming", "游戏娱乐"),
            new TranslateOptionItem("ecommerce", "跨境电商")
        };

        public static string GetLanguageLabel(string code)
        {
            if (string.IsNullOrEmpty(code)) return "简体中文";
            string c = code.Trim().ToLowerInvariant();
            for (int i = 0; i < TargetLanguages.Length; i++)
            {
                if (TargetLanguages[i].Code == c) return TargetLanguages[i].Label;
            }
            for (int i = 0; i < SourceLanguages.Length; i++)
            {
                if (SourceLanguages[i].Code == c) return SourceLanguages[i].Label;
            }
            return code;
        }

        public static string GetCompactLanguageLabel(string code, bool forTarget)
        {
            if (string.IsNullOrEmpty(code)) return forTarget ? "简体中文" : "自动检测";
            string c = code.Trim().ToLowerInvariant();
            if (c == "auto") return forTarget ? "智能互译" : "自动检测";
            if (c == "zh" || c == "zh-cn" || c == "zh-hans") return "简体中文";
            if (c == "zh-tw" || c == "zh-hant") return "繁体中文";
            if (c == "tl" || c == "fil" || c == "tagalog") return "菲律宾语";
            if (c == "en" || c.StartsWith("en-")) return "英语";
            if (c == "ja" || c == "jp") return "日语";
            if (c == "ko" || c == "kr") return "韩语";
            string full = GetLanguageLabel(c);
            int paren = full.IndexOf('(');
            if (paren > 0) full = full.Substring(0, paren).Trim();
            return full;
        }

        public static string GetSceneLabel(string code)
        {
            if (string.IsNullOrEmpty(code)) return "通用场景";
            for (int i = 0; i < Scenes.Length; i++)
            {
                if (Scenes[i].Code == code) return Scenes[i].Label;
            }
            return "通用场景";
        }

        public static string ResolveModelName(AiConfig ai, string modelTier)
        {
            string baseUrl = (ai != null && !string.IsNullOrWhiteSpace(ai.BaseUrl))
                ? ai.BaseUrl.Trim()
                : "https://api.deepseek.com/v1";
            bool isDeepSeekOfficial = baseUrl.IndexOf("deepseek.com", StringComparison.OrdinalIgnoreCase) >= 0;
            bool isAdvanced = string.Equals(modelTier, "advanced", StringComparison.OrdinalIgnoreCase);

            if (isDeepSeekOfficial)
            {
                return isAdvanced ? "deepseek-reasoner" : "deepseek-chat";
            }

            if (ai != null && !string.IsNullOrWhiteSpace(ai.Model))
                return ai.Model.Trim();

            return isAdvanced ? "deepseek-reasoner" : "deepseek-chat";
        }

        public static string ResolveEndpoint(AiConfig ai)
        {
            string baseUrl = (ai != null && !string.IsNullOrWhiteSpace(ai.BaseUrl))
                ? ai.BaseUrl.Trim()
                : "https://api.deepseek.com/v1";
            baseUrl = baseUrl.TrimEnd('/');
            if (baseUrl.EndsWith("/chat/completions", StringComparison.OrdinalIgnoreCase))
                return baseUrl;
            return baseUrl + "/chat/completions";
        }

        /// <summary>
        /// Returns true if the text contains any non-Chinese foreign language text that can/should be translated
        /// (English/Latin words >= 2 letters, Japanese Kana, Korean Hangul, Cyrillic, Greek, Arabic, Thai, etc.).
        /// Used so mixed Chinese + foreign text NEVER gets falsely flipped away from Chinese target!
        /// </summary>
        public static bool HasTranslatableForeignText(string text)
        {
            if (string.IsNullOrWhiteSpace(text)) return false;
            int latinRun = 0;
            for (int i = 0; i < text.Length; i++)
            {
                char ch = text[i];
                // Japanese Hiragana / Katakana
                if ((ch >= '\u3040' && ch <= '\u309F') || (ch >= '\u30A0' && ch <= '\u30FF'))
                    return true;
                // Korean Hangul
                if ((ch >= '\uAC00' && ch <= '\uD7AF') || (ch >= '\u1100' && ch <= '\u11FF'))
                    return true;
                // Cyrillic, Greek, Arabic, Hebrew, Devanagari, Thai, Myanmar, Khmer
                if ((ch >= '\u0400' && ch <= '\u04FF')
                    || (ch >= '\u0370' && ch <= '\u03FF')
                    || (ch >= '\u0600' && ch <= '\u06FF')
                    || (ch >= '\u0590' && ch <= '\u05FF')
                    || (ch >= '\u0900' && ch <= '\u097F')
                    || (ch >= '\u0E00' && ch <= '\u0E7F')
                    || (ch >= '\u1000' && ch <= '\u109F')
                    || (ch >= '\u1780' && ch <= '\u17FF'))
                    return true;
                // Latin, European accented, and Vietnamese extended Latin letters
                if ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z')
                    || (ch >= '\u00C0' && ch <= '\u024F')
                    || (ch >= '\u1E00' && ch <= '\u1EFF'))
                {
                    latinRun++;
                    if (latinRun >= 2) return true;
                }
                else
                {
                    latinRun = 0;
                }
            }
            return false;
        }

        private static bool HasCjkOrNonLatinScript(string text)
        {
            if (string.IsNullOrWhiteSpace(text)) return false;
            for (int i = 0; i < text.Length; i++)
            {
                char ch = text[i];
                if ((ch >= '\u4E00' && ch <= '\u9FFF')
                    || (ch >= '\u3040' && ch <= '\u30FF')
                    || (ch >= '\uAC00' && ch <= '\uD7AF')
                    || (ch >= '\u0400' && ch <= '\u04FF')
                    || (ch >= '\u0600' && ch <= '\u06FF')
                    || (ch >= '\u0900' && ch <= '\u097F')
                    || (ch >= '\u0E00' && ch <= '\u0E7F')
                    || (ch >= '\u1000' && ch <= '\u109F')
                    || (ch >= '\u1780' && ch <= '\u17FF'))
                    return true;
            }
            return false;
        }

        public static bool IsPredominantlyChinese(string text)
        {
            if (string.IsNullOrWhiteSpace(text)) return false;
            int cjk = 0;
            int latin = 0;
            for (int i = 0; i < text.Length; i++)
            {
                char ch = text[i];
                if (ch >= '\u4E00' && ch <= '\u9FFF') cjk++;
                else if ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z')) latin++;
            }
            if (cjk == 0) return false;
            return cjk >= 2 && (cjk * 3 >= latin);
        }

        public static string ResolveEffectiveTargetLang(string sourceLang, string targetLang, string text, out bool autoFlipped)
        {
            autoFlipped = false;
            string src = string.IsNullOrWhiteSpace(sourceLang) ? "auto" : sourceLang.Trim().ToLowerInvariant();
            string dst = string.IsNullOrWhiteSpace(targetLang) ? "zh" : targetLang.Trim().ToLowerInvariant();

            bool hasForeign = HasTranslatableForeignText(text);
            bool hasCjk = HasCjkOrNonLatinScript(text);

            if (dst == "auto")
            {
                // Smart ZH <-> EN: if ANY foreign text exists (even mixed with Chinese!), ALWAYS translate remaining foreign parts to ZH!
                // Only translate to EN when the text is pure Chinese with zero foreign words.
                return hasForeign ? "zh" : (hasCjk ? "en" : "zh");
            }

            if (src == "auto")
            {
                // When targeting Chinese: NEVER flip away from Chinese if there is ANY foreign language text mixed in!
                if (dst == "zh" && hasCjk && !hasForeign)
                {
                    autoFlipped = true;
                    return "en";
                }
                // When targeting English: NEVER flip away from English if there is ANY CJK/non-Latin text mixed in!
                if (dst == "en" && !hasCjk && HasMostlyAsciiLatin(text))
                {
                    autoFlipped = true;
                    return "zh";
                }
            }
            return dst;
        }

        private static bool HasMostlyAsciiLatin(string text)
        {
            if (string.IsNullOrWhiteSpace(text)) return false;
            int latin = 0;
            int otherLetters = 0;
            for (int i = 0; i < text.Length; i++)
            {
                char ch = text[i];
                if ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z')) latin++;
                else if (char.IsLetter(ch)) otherLetters++;
            }
            return latin >= 3 && otherLetters == 0;
        }

        private static string BuildSceneInstruction(string scene)
        {
            if (scene == "tech")
                return "领域：软件工程与编程技术。保留代码片段、命令行、路径、变量名、API 名称与业内通用英文缩写，专业术语准确规范。";
            if (scene == "academic")
                return "领域：学术论文与科研文献。译文需严谨客观、逻辑严密，使用规范的学术书面表达。";
            if (scene == "business")
                return "领域：商务邮件与职场办公。译文需得体、清晰、简洁、符合专业商务沟通礼仪。";
            if (scene == "gaming")
                return "领域：游戏界面、技能描述与剧情台词。译文需自然传神、简练贴合中文/英文玩家习惯。";
            if (scene == "ecommerce")
                return "领域：跨境电商（商品标题、详情页、客服沟通、运营后台）。译文需地道自然、符合电商平台表达习惯。";
            return "领域：通用日常与专业混合场景。追求信达雅，语序自然流畅，避免生硬机翻味。";
        }

        private static string BuildTextSystemPrompt(string sourceLang, string effectiveTargetLang, string scene)
        {
            string targetName = GetLanguageLabel(effectiveTargetLang);
            string sourceHint = (string.IsNullOrEmpty(sourceLang) || sourceLang == "auto")
                ? "自动识别原文语言"
                : ("原文语言为" + GetLanguageLabel(sourceLang));

            var sb = new StringBuilder();
            sb.AppendLine("你是一位精通多国语言的专业高级翻译专家。");
            sb.AppendLine(string.Format("任务：{0}，并将用户输入完整、准确地翻译为【{1}】。", sourceHint, targetName));
            sb.AppendLine(BuildSceneInstruction(scene));
            sb.AppendLine("严格要求：");
            sb.AppendLine("1. 只输出最终译文，严禁添加任何解释、前缀、引号或诸如“译文如下：”的多余文字。");
            sb.AppendLine("2. 严格保留原文的段落换行、列表结构、数字、链接与 Markdown 格式。");
            sb.AppendLine("3. 对习语、专业术语、长难句按语境意译，确保准确度与可读性显著高于传统词典机翻。");
            if (effectiveTargetLang == "zh")
            {
                sb.AppendLine("4. 【中外交杂强制规则】原文中可能同时混杂中文和任意其他语言（包括菲律宾语/Tagalog、菲英混杂 Taglish、英语、马来语、印尼语、泰语、越南语、日语、韩语、俄语、法语、德语、西班牙语等）。无论原本的中文占比多少，你都必须把其中所有非中文的外语部分完整、精准地翻译为简体中文，并与原本的中文内容自然无缝拼接、完整保留一起输出！严禁因为原文含有中文就跳过翻译、照抄外语或删掉原本的中文。");
            }
            else if (effectiveTargetLang == "tl")
            {
                sb.AppendLine("4. 【菲律宾语地道表达规则】请翻译为自然地道的现代菲律宾语（Filipino / Tagalog），贴合菲律宾本地日常与客服/电商交流习惯（适度使用礼貌词 po）；若原文混杂多种语言，请将所有非菲律宾语部分统一译为菲律宾语并自然衔接完整输出。");
            }
            else
            {
                sb.AppendLine(string.Format("4. 【多语混排强制规则】若原文中同时混杂【{0}】与其他语言，请完整保留原本已是【{0}】的部分，并将剩余所有其他语言部分精准翻译为【{0}】后自然拼接一起输出，不得遗漏。", targetName));
            }
            return sb.ToString();
        }

        private static string BuildScreenshotSystemPrompt(string sourceLang, string effectiveTargetLang, string scene)
        {
            string targetName = GetLanguageLabel(effectiveTargetLang);
            string sourceHint = (string.IsNullOrEmpty(sourceLang) || sourceLang == "auto")
                ? "自动识别语言"
                : ("主要源语言为" + GetLanguageLabel(sourceLang));

            var sb = new StringBuilder();
            sb.AppendLine("你是专业屏幕截图 OCR 纠错与高精度翻译引擎。");
            sb.AppendLine(string.Format("任务：{0}，将用户提供的屏幕截图分块 OCR 文本先结合上下文智能纠正 OCR 误差，再精准翻译为【{1}】。", sourceHint, targetName));
            sb.AppendLine(BuildSceneInstruction(scene));
            sb.AppendLine("关键能力要求：");
            sb.AppendLine("1. 每个 block 对应原截图中的【独立一行】，请结合整张截图的全局上下文自动修复常见 OCR 误差（如断词 provi des -> provides、汉字部首拆分 氵 则 -> 测、O/0 或 l/I 混淆、标点误识）。");
            sb.AppendLine("2. 严格保持 1 对 1 逐行对应输出（输入有几个 id 就输出几个 id，绝不把多行合并进同一个 block）；若相邻两行合起来是一个跨行句子，请结合上下文整体准确理解后，将译文自然拆分回对应的每一行 id，使每行译文准确贴合原行位置。");
            if (effectiveTargetLang == "zh")
            {
                sb.AppendLine("3. 【中外交杂截图强制规则】截图中可能同时包含中文行、外语行（含菲律宾语/Tagalog、菲英混杂 Taglish、英语、东南亚及欧美各语种）、或同一行内多语混排。你必须：纯中文行保持原本中文（仅做轻微 OCR 纠错，绝不翻成外语）；中外交杂行必须把所有非中文的外语部分完整精准地译成简体中文，并与该行原本的中文自然拼接保留一起输出；纯外语行完整译成简体中文。严禁因为截图含中文就跳过翻译或原样照抄外语！");
            }
            else if (effectiveTargetLang == "tl")
            {
                sb.AppendLine("3. 【菲律宾语截图规则】请准确翻译为自然地道的菲律宾语（Filipino / Tagalog），保留必要礼貌用语且贴合原行长度，若混杂多语种则统一译成菲律宾语。");
            }
            else
            {
                sb.AppendLine(string.Format("3. 【多语混排截图强制规则】截图中若同时包含【{0}】与其他语言，原本已是【{0}】的部分完整保留，剩余所有其他语言部分全部精准译为【{0}】并与原内容自然拼接输出。", targetName));
            }
            sb.AppendLine("4. 若某行仅为纯数字、版本号或 URL，clean 纠错后保留原样，trans 保持最自然表示；其余外语文本务必完整翻译，贴合原行长度以便直接原位覆盖在截图对应那一行上。");
            sb.AppendLine("5. 必须严格输出合法 JSON 对象（不要输出任何 Markdown 代码块标记或多余说明），格式如下：");
            sb.AppendLine("{\"detectedLang\":\"en\",\"blocks\":[{\"id\":0,\"clean\":\"纠错后原文\",\"trans\":\"精准译文\"}]}");
            return sb.ToString();
        }

        private static string FormatFriendlyHttpError(HttpStatusCode status, string responseBody)
        {
            int code = (int)status;
            if (code == 401)
                return "DeepSeek API Key 无效或已过期（HTTP 401），请点击「⚙ DeepSeek 配置」检查密钥。";
            if (code == 402)
                return "DeepSeek 账户余额不足（HTTP 402），请前往 platform.deepseek.com 充值后重试。";
            if (code == 429)
                return "DeepSeek 接口请求频率超限（HTTP 429），请稍候 2 秒再试。";
            if (code == 404)
                return "接口地址或模型名称不正确（HTTP 404），请确认 Base URL 为 https://api.deepseek.com/v1。";
            if (code >= 500)
                return string.Format("DeepSeek 服务器暂时繁忙（HTTP {0}），请稍后重试。", code);

            string detail = "";
            try
            {
                if (!string.IsNullOrWhiteSpace(responseBody))
                {
                    var ser = new JavaScriptSerializer();
                    var obj = ser.Deserialize<Dictionary<string, object>>(responseBody);
                    if (obj != null && obj.ContainsKey("error"))
                    {
                        var errObj = obj["error"] as Dictionary<string, object>;
                        if (errObj != null && errObj.ContainsKey("message") && errObj["message"] != null)
                            detail = errObj["message"].ToString();
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("DeepSeekTranslateService.FormatFriendlyHttpError", diagEx); }

            if (!string.IsNullOrEmpty(detail))
            {
                if (detail.Length > 160) detail = detail.Substring(0, 160) + "...";
                return string.Format("请求失败 (HTTP {0})：{1}", code, detail);
            }
            return string.Format("DeepSeek 接口请求失败 (HTTP {0})", code);
        }

        public static async Task<TextTranslateResult> TranslateTextStreamAsync(
            AiConfig ai,
            string sourceText,
            string sourceLang,
            string targetLang,
            string scene,
            string modelTier,
            Action<string> onDelta,
            Action<string> onStatus,
            CancellationToken ct)
        {
            var sw = Stopwatch.StartNew();
            if (string.IsNullOrWhiteSpace(sourceText))
                return new TextTranslateResult { Success = true, TranslatedText = "" };

            if (ai == null || string.IsNullOrWhiteSpace(ai.ApiKey))
            {
                string urlCheck = ai != null ? (ai.BaseUrl ?? "") : "";
                bool isLocal = urlCheck.IndexOf("localhost", StringComparison.OrdinalIgnoreCase) >= 0
                    || urlCheck.IndexOf("127.0.0.1", StringComparison.OrdinalIgnoreCase) >= 0;
                if (!isLocal)
                    return new TextTranslateResult { Success = false, Error = "请先点击右上角「⚙ DeepSeek 配置」填写 DeepSeek API Key。" };
            }

            bool autoFlipped;
            string effectiveTarget = ResolveEffectiveTargetLang(sourceLang, targetLang, sourceText, out autoFlipped);
            string model = ResolveModelName(ai, modelTier);
            string endpoint = ResolveEndpoint(ai);
            string sysPrompt = BuildTextSystemPrompt(sourceLang, effectiveTarget, scene);

            var ser = new JavaScriptSerializer { MaxJsonLength = 8 * 1024 * 1024 };
            var payload = new Dictionary<string, object>();
            payload["model"] = model;
            payload["stream"] = true;
            if (model.IndexOf("reasoner", StringComparison.OrdinalIgnoreCase) < 0)
                payload["temperature"] = 0.2;
            payload["messages"] = new object[]
            {
                new Dictionary<string, object> { { "role", "system" }, { "content", sysPrompt } },
                new Dictionary<string, object> { { "role", "user" }, { "content", sourceText } }
            };

            string jsonBody = ser.Serialize(payload);
            int timeoutSec = model.IndexOf("reasoner", StringComparison.OrdinalIgnoreCase) >= 0 ? 90 : 45;

            using (var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct))
            {
                timeoutCts.CancelAfter(TimeSpan.FromSeconds(timeoutSec));
                try
                {
                    using (var req = new HttpRequestMessage(HttpMethod.Post, endpoint))
                    {
                        if (ai != null && !string.IsNullOrWhiteSpace(ai.ApiKey))
                            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", ai.ApiKey.Trim());
                        req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("text/event-stream"));
                        req.Content = new StringContent(jsonBody, Encoding.UTF8, "application/json");

                        using (var resp = await SharedHttp.SendAsync(req, HttpCompletionOption.ResponseHeadersRead, timeoutCts.Token).ConfigureAwait(false))
                        {
                            if (!resp.IsSuccessStatusCode)
                            {
                                string errBody = await resp.Content.ReadAsStringAsync().ConfigureAwait(false);
                                return new TextTranslateResult
                                {
                                    Success = false,
                                    Error = FormatFriendlyHttpError(resp.StatusCode, errBody),
                                    ModelUsed = model,
                                    ElapsedMs = sw.ElapsedMilliseconds
                                };
                            }

                            var acc = new StringBuilder();
                            bool notifiedReasoning = false;
                            bool gotContent = false;

                            using (var stream = await resp.Content.ReadAsStreamAsync().ConfigureAwait(false))
                            using (var reader = new StreamReader(stream, Encoding.UTF8))
                            {
                                while (!reader.EndOfStream)
                                {
                                    timeoutCts.Token.ThrowIfCancellationRequested();
                                    string line = await reader.ReadLineAsync().ConfigureAwait(false);
                                    if (line == null) break;
                                    line = line.Trim();
                                    if (line.Length == 0 || line.StartsWith(":", StringComparison.Ordinal)) continue;
                                    if (!line.StartsWith("data:", StringComparison.Ordinal)) continue;

                                    string data = line.Substring(5).Trim();
                                    if (data == "[DONE]") break;

                                    string deltaContent;
                                    string deltaReason;
                                    if (TryParseSseDelta(ser, data, out deltaContent, out deltaReason))
                                    {
                                        if (!string.IsNullOrEmpty(deltaReason) && !notifiedReasoning && !gotContent)
                                        {
                                            notifiedReasoning = true;
                                            if (onStatus != null) onStatus("🧠 DeepSeek 深度推理中…");
                                        }
                                        if (!string.IsNullOrEmpty(deltaContent))
                                        {
                                            if (!gotContent)
                                            {
                                                gotContent = true;
                                                if (onStatus != null) onStatus("✨ 正在生成译文…");
                                            }
                                            acc.Append(deltaContent);
                                            if (onDelta != null) onDelta(deltaContent);
                                        }
                                    }
                                }
                            }

                            return new TextTranslateResult
                            {
                                Success = true,
                                TranslatedText = acc.ToString().Trim(),
                                EffectiveTargetLang = effectiveTarget,
                                ModelUsed = model,
                                ElapsedMs = sw.ElapsedMilliseconds,
                                AutoFlipped = autoFlipped
                            };
                        }
                    }
                }
                catch (OperationCanceledException)
                {
                    if (ct.IsCancellationRequested)
                        return new TextTranslateResult { Success = false, Error = "已取消翻译", ModelUsed = model, ElapsedMs = sw.ElapsedMilliseconds };
                    return new TextTranslateResult { Success = false, Error = "DeepSeek 请求超时，请检查网络或代理连接后重试。", ModelUsed = model, ElapsedMs = sw.ElapsedMilliseconds };
                }
                catch (Exception ex)
                {
                    return new TextTranslateResult
                    {
                        Success = false,
                        Error = "网络请求异常：" + ex.Message,
                        ModelUsed = model,
                        ElapsedMs = sw.ElapsedMilliseconds
                    };
                }
            }
        }

        public static async Task<ScreenshotTranslateResult> TranslateOcrBlocksAsync(
            AiConfig ai,
            List<OcrTextBlock> ocrBlocks,
            string sourceLang,
            string targetLang,
            string scene,
            string modelTier,
            CancellationToken ct)
        {
            var sw = Stopwatch.StartNew();
            var res = new ScreenshotTranslateResult();
            if (ocrBlocks == null || ocrBlocks.Count == 0)
            {
                res.Success = false;
                res.Error = "截图区域内未识别到文字，请尝试框选更清晰的文字区域。";
                return res;
            }

            // Clone blocks so caller's list is cleanly populated
            var blocks = ocrBlocks.Select(b => new OcrTextBlock
            {
                Id = b.Id,
                X = b.X,
                Y = b.Y,
                Width = b.Width,
                Height = b.Height,
                AvgLineHeight = b.AvgLineHeight,
                LineCount = b.LineCount,
                Text = b.Text,
                CleanedText = b.Text,
                TranslatedText = ""
            }).ToList();
            res.Blocks = blocks;

            string combinedRaw = string.Join("\n", blocks.Select(b => b.Text).ToArray());
            res.OriginalText = combinedRaw;

            if (ai == null || string.IsNullOrWhiteSpace(ai.ApiKey))
            {
                string urlCheck = ai != null ? (ai.BaseUrl ?? "") : "";
                bool isLocal = urlCheck.IndexOf("localhost", StringComparison.OrdinalIgnoreCase) >= 0
                    || urlCheck.IndexOf("127.0.0.1", StringComparison.OrdinalIgnoreCase) >= 0;
                if (!isLocal)
                {
                    res.Success = false;
                    res.Error = "请先在「AI 翻译 → ⚙ DeepSeek 配置」填写 DeepSeek API Key。";
                    return res;
                }
            }

            bool autoFlipped;
            string effectiveTarget = ResolveEffectiveTargetLang(sourceLang, targetLang, combinedRaw, out autoFlipped);
            string model = ResolveModelName(ai, modelTier);
            string endpoint = ResolveEndpoint(ai);
            string sysPrompt = BuildScreenshotSystemPrompt(sourceLang, effectiveTarget, scene);

            res.EffectiveTargetLang = effectiveTarget;
            res.ModelUsed = model;

            var ser = new JavaScriptSerializer { MaxJsonLength = 8 * 1024 * 1024 };
            var blockInput = blocks.Select(b => new Dictionary<string, object>
            {
                { "id", b.Id },
                { "text", b.Text }
            }).ToList();

            string userJson = ser.Serialize(new Dictionary<string, object>
            {
                { "blocks", blockInput }
            });

            var payload = new Dictionary<string, object>();
            payload["model"] = model;
            payload["stream"] = false;
            if (model.IndexOf("reasoner", StringComparison.OrdinalIgnoreCase) < 0)
            {
                payload["temperature"] = 0.15;
                payload["response_format"] = new Dictionary<string, object> { { "type", "json_object" } };
            }
            payload["messages"] = new object[]
            {
                new Dictionary<string, object> { { "role", "system" }, { "content", sysPrompt } },
                new Dictionary<string, object> { { "role", "user" }, { "content", userJson } }
            };

            string jsonBody = ser.Serialize(payload);
            int timeoutSec = model.IndexOf("reasoner", StringComparison.OrdinalIgnoreCase) >= 0 ? 90 : 45;

            using (var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct))
            {
                timeoutCts.CancelAfter(TimeSpan.FromSeconds(timeoutSec));
                try
                {
                    using (var req = new HttpRequestMessage(HttpMethod.Post, endpoint))
                    {
                        if (ai != null && !string.IsNullOrWhiteSpace(ai.ApiKey))
                            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", ai.ApiKey.Trim());
                        req.Content = new StringContent(jsonBody, Encoding.UTF8, "application/json");

                        using (var resp = await SharedHttp.SendAsync(req, timeoutCts.Token).ConfigureAwait(false))
                        {
                            string body = await resp.Content.ReadAsStringAsync().ConfigureAwait(false);
                            if (!resp.IsSuccessStatusCode)
                            {
                                res.Success = false;
                                res.Error = FormatFriendlyHttpError(resp.StatusCode, body);
                                res.TranslateMs = sw.ElapsedMilliseconds;
                                return res;
                            }

                            string content = ExtractCompletionContent(ser, body);
                            ApplyStructuredBlockResponse(ser, content, blocks, res);
                            res.Success = true;
                            res.TranslateMs = sw.ElapsedMilliseconds;
                            return res;
                        }
                    }
                }
                catch (OperationCanceledException)
                {
                    res.Success = false;
                    res.Error = ct.IsCancellationRequested ? "已取消翻译" : "DeepSeek 翻译请求超时，请稍后重试。";
                    res.TranslateMs = sw.ElapsedMilliseconds;
                    return res;
                }
                catch (Exception ex)
                {
                    res.Success = false;
                    res.Error = "DeepSeek 翻译异常：" + ex.Message;
                    res.TranslateMs = sw.ElapsedMilliseconds;
                    return res;
                }
            }
        }

        public static async Task<TextTranslateResult> RunQuickAiActionAsync(
            AiConfig ai,
            string sourceText,
            string translatedText,
            string actionType,
            string targetLang,
            Action<string> onDelta,
            CancellationToken ct)
        {
            var sw = Stopwatch.StartNew();
            string src = (sourceText ?? "").Trim();
            string tr = (translatedText ?? "").Trim();
            if (string.IsNullOrEmpty(src) && string.IsNullOrEmpty(tr))
                return new TextTranslateResult { Success = false, Error = "暂无可处理的文字内容。" };

            if (ai == null || string.IsNullOrWhiteSpace(ai.ApiKey))
            {
                string urlCheck = ai != null ? (ai.BaseUrl ?? "") : "";
                bool isLocal = urlCheck.IndexOf("localhost", StringComparison.OrdinalIgnoreCase) >= 0
                    || urlCheck.IndexOf("127.0.0.1", StringComparison.OrdinalIgnoreCase) >= 0;
                if (!isLocal)
                    return new TextTranslateResult { Success = false, Error = "请先在「AI 翻译 → ⚙ 配置密钥」填写 DeepSeek API Key。" };
            }

            string targetName = GetCompactLanguageLabel(string.IsNullOrEmpty(targetLang) || targetLang == "auto" ? "zh" : targetLang, true);
            string sysPrompt;
            string userPrompt;
            string tier = "standard";

            if (actionType == "summarize")
            {
                sysPrompt = string.Format(
                    "你是高效信息提炼助手。请使用【{0}】对截屏识别内容进行简明扼要的核心总结：输出 2~5 条清晰要点（使用“• ”开头），去除冗余废话，不添加寒暄或多余解释。",
                    targetName);
                userPrompt = string.IsNullOrEmpty(tr)
                    ? ("截屏内容：\n" + src)
                    : ("截屏原文：\n" + src + "\n\n当前译文：\n" + tr);
            }
            else if (actionType == "polish")
            {
                sysPrompt = string.Format(
                    "你是资深【{0}】文字润色与本地化专家。请结合原文语境，将译文润色得更加地道、自然、简洁流畅，严格忠实原意，保留原有列表/换行结构。只输出润色后的最终文本，不要输出解释或引号。",
                    targetName);
                userPrompt = string.IsNullOrEmpty(tr)
                    ? src
                    : ("原文：\n" + src + "\n\n待润色译文：\n" + tr);
            }
            else
            {
                tier = "advanced";
                sysPrompt = string.Format(
                    "你是专业深度翻译专家。请结合上下文精确理解原文含义，以信达雅的标准将其完整译为【{0}】，保留条目结构与专有名词准确性。只输出最终高质量译文，不输出额外说明。",
                    targetName);
                userPrompt = string.IsNullOrEmpty(src) ? tr : src;
            }

            string model = ResolveModelName(ai, tier);
            string endpoint = ResolveEndpoint(ai);
            var ser = new JavaScriptSerializer { MaxJsonLength = 8 * 1024 * 1024 };
            var payload = new Dictionary<string, object>();
            payload["model"] = model;
            payload["stream"] = true;
            if (model.IndexOf("reasoner", StringComparison.OrdinalIgnoreCase) < 0)
                payload["temperature"] = 0.25;
            payload["messages"] = new object[]
            {
                new Dictionary<string, object> { { "role", "system" }, { "content", sysPrompt } },
                new Dictionary<string, object> { { "role", "user" }, { "content", userPrompt } }
            };

            string jsonBody = ser.Serialize(payload);
            int timeoutSec = model.IndexOf("reasoner", StringComparison.OrdinalIgnoreCase) >= 0 ? 90 : 45;

            using (var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct))
            {
                timeoutCts.CancelAfter(TimeSpan.FromSeconds(timeoutSec));
                try
                {
                    using (var req = new HttpRequestMessage(HttpMethod.Post, endpoint))
                    {
                        if (ai != null && !string.IsNullOrWhiteSpace(ai.ApiKey))
                            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", ai.ApiKey.Trim());
                        req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("text/event-stream"));
                        req.Content = new StringContent(jsonBody, Encoding.UTF8, "application/json");

                        using (var resp = await SharedHttp.SendAsync(req, HttpCompletionOption.ResponseHeadersRead, timeoutCts.Token).ConfigureAwait(false))
                        {
                            if (!resp.IsSuccessStatusCode)
                            {
                                string errBody = await resp.Content.ReadAsStringAsync().ConfigureAwait(false);
                                return new TextTranslateResult
                                {
                                    Success = false,
                                    Error = FormatFriendlyHttpError(resp.StatusCode, errBody),
                                    ModelUsed = model,
                                    ElapsedMs = sw.ElapsedMilliseconds
                                };
                            }

                            var acc = new StringBuilder();
                            using (var stream = await resp.Content.ReadAsStreamAsync().ConfigureAwait(false))
                            using (var reader = new StreamReader(stream, Encoding.UTF8))
                            {
                                while (!reader.EndOfStream)
                                {
                                    timeoutCts.Token.ThrowIfCancellationRequested();
                                    string line = await reader.ReadLineAsync().ConfigureAwait(false);
                                    if (line == null) break;
                                    line = line.Trim();
                                    if (line.Length == 0 || !line.StartsWith("data:", StringComparison.Ordinal)) continue;
                                    string data = line.Substring(5).Trim();
                                    if (data == "[DONE]") break;

                                    string deltaContent;
                                    string deltaReason;
                                    if (TryParseSseDelta(ser, data, out deltaContent, out deltaReason) && !string.IsNullOrEmpty(deltaContent))
                                    {
                                        acc.Append(deltaContent);
                                        if (onDelta != null) onDelta(deltaContent);
                                    }
                                }
                            }

                            return new TextTranslateResult
                            {
                                Success = true,
                                TranslatedText = acc.ToString().Trim(),
                                EffectiveTargetLang = targetLang,
                                ModelUsed = model,
                                ElapsedMs = sw.ElapsedMilliseconds
                            };
                        }
                    }
                }
                catch (OperationCanceledException)
                {
                    return new TextTranslateResult
                    {
                        Success = false,
                        Error = ct.IsCancellationRequested ? "已取消" : "DeepSeek 请求超时，请稍后重试。",
                        ModelUsed = model,
                        ElapsedMs = sw.ElapsedMilliseconds
                    };
                }
                catch (Exception ex)
                {
                    return new TextTranslateResult
                    {
                        Success = false,
                        Error = "AI 请求异常：" + ex.Message,
                        ModelUsed = model,
                        ElapsedMs = sw.ElapsedMilliseconds
                    };
                }
            }
        }

        public static async Task<string> TestConnectionAsync(AiConfig ai, CancellationToken ct)
        {
            var r = await TranslateTextStreamAsync(
                ai,
                "Hello, DeepSeek!",
                "en",
                "zh",
                "general",
                "standard",
                null,
                null,
                ct).ConfigureAwait(false);

            if (!r.Success)
                throw new Exception(r.Error);

            return string.Format("连接成功！（模型 {0} · 耗时 {1} ms · 测试返回：{2}）",
                r.ModelUsed, r.ElapsedMs, r.TranslatedText);
        }

        public static bool TryParseSseDelta(JavaScriptSerializer ser, string json, out string content, out string reasoning)
        {
            content = null;
            reasoning = null;
            try
            {
                var root = ser.Deserialize<Dictionary<string, object>>(json);
                if (root == null || !root.ContainsKey("choices")) return false;
                var choices = root["choices"] as ArrayList;
                if (choices == null || choices.Count == 0) return false;
                var first = choices[0] as Dictionary<string, object>;
                if (first == null || !first.ContainsKey("delta")) return false;
                var delta = first["delta"] as Dictionary<string, object>;
                if (delta == null) return false;
                if (delta.ContainsKey("content") && delta["content"] != null)
                    content = delta["content"].ToString();
                if (delta.ContainsKey("reasoning_content") && delta["reasoning_content"] != null)
                    reasoning = delta["reasoning_content"].ToString();
                return true;
            }
            catch { return false; }
        }

        private static string ExtractCompletionContent(JavaScriptSerializer ser, string body)
        {
            var root = ser.Deserialize<Dictionary<string, object>>(body);
            if (root == null || !root.ContainsKey("choices")) return "";
            var choices = root["choices"] as ArrayList;
            if (choices == null || choices.Count == 0) return "";
            var first = choices[0] as Dictionary<string, object>;
            if (first == null || !first.ContainsKey("message")) return "";
            var msg = first["message"] as Dictionary<string, object>;
            if (msg == null || !msg.ContainsKey("content") || msg["content"] == null) return "";
            return msg["content"].ToString().Trim();
        }

        public static void ApplyStructuredBlockResponse(JavaScriptSerializer ser, string rawContent, List<OcrTextBlock> blocks, ScreenshotTranslateResult result)
        {
            string cleaned = (rawContent ?? "").Trim();
            cleaned = Regex.Replace(cleaned, @"^```json\s*|^```\s*|\s*```$", "", RegexOptions.IgnoreCase).Trim();

            // Locate outer JSON object if wrapped by stray text
            int firstBrace = cleaned.IndexOf('{');
            int lastBrace = cleaned.LastIndexOf('}');
            if (firstBrace >= 0 && lastBrace > firstBrace)
                cleaned = cleaned.Substring(firstBrace, lastBrace - firstBrace + 1);

            bool parsed = false;
            try
            {
                var root = ser.Deserialize<Dictionary<string, object>>(cleaned);
                if (root != null)
                {
                    if (root.ContainsKey("detectedLang") && root["detectedLang"] != null)
                        result.DetectedLang = root["detectedLang"].ToString();

                    var arr = root.ContainsKey("blocks") ? root["blocks"] as ArrayList : null;
                    if (arr != null && arr.Count > 0)
                    {
                        var byId = blocks.ToDictionary(b => b.Id, b => b);
                        foreach (object itemObj in arr)
                        {
                            var item = itemObj as Dictionary<string, object>;
                            if (item == null || !item.ContainsKey("id") || item["id"] == null) continue;
                            int bid;
                            if (!int.TryParse(item["id"].ToString(), out bid)) continue;
                            OcrTextBlock blk;
                            if (!byId.TryGetValue(bid, out blk)) continue;

                            if (item.ContainsKey("clean") && item["clean"] != null)
                            {
                                string cText = item["clean"].ToString().Trim();
                                if (!string.IsNullOrEmpty(cText)) blk.CleanedText = cText;
                            }
                            if (item.ContainsKey("trans") && item["trans"] != null)
                            {
                                blk.TranslatedText = item["trans"].ToString().Trim();
                            }
                        }
                        parsed = true;
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("DeepSeekTranslateService.ApplyStructuredBlockResponse", diagEx); }

            if (!parsed)
            {
                // Graceful fallback if model returned plain translation text
                if (blocks.Count == 1)
                {
                    blocks[0].TranslatedText = (rawContent ?? "").Trim();
                }
                else
                {
                    string[] lines = (rawContent ?? "").Split(new[] { "\r\n", "\n" }, StringSplitOptions.RemoveEmptyEntries);
                    for (int i = 0; i < blocks.Count; i++)
                    {
                        blocks[i].TranslatedText = i < lines.Length ? lines[i].Trim() : blocks[i].Text;
                    }
                }
            }

            for (int i = 0; i < blocks.Count; i++)
            {
                if (string.IsNullOrWhiteSpace(blocks[i].CleanedText))
                    blocks[i].CleanedText = blocks[i].Text;
                if (string.IsNullOrWhiteSpace(blocks[i].TranslatedText))
                    blocks[i].TranslatedText = blocks[i].CleanedText;
            }

            result.OriginalText = string.Join("\n", blocks.Select(b => b.CleanedText).ToArray());
            result.TranslatedText = string.Join("\n", blocks.Select(b => b.TranslatedText).ToArray());
        }
    }
}
