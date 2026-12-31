using System;
using System.Collections.Generic;
using System.Globalization;
using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

namespace DeskPilot
{
    public sealed class WidgetPermissionFlags
    {
        [JsonPropertyName("network")] public bool Network { get; set; }
        [JsonPropertyName("allowedDomains")] public List<string> AllowedDomains { get; set; } = new List<string>();
        [JsonPropertyName("systemStats")] public bool SystemStats { get; set; }
        [JsonPropertyName("clipboardRead")] public bool ClipboardRead { get; set; }
    }

    public sealed class WidgetNode
    {
        [JsonPropertyName("type")] public string Type { get; set; }
        [JsonPropertyName("name")] public string Name { get; set; }
        [JsonPropertyName("text")] public string Text { get; set; }
        [JsonPropertyName("placeholder")] public string Placeholder { get; set; }
        [JsonPropertyName("submitText")] public string SubmitText { get; set; }
        [JsonPropertyName("bind")] public string Bind { get; set; }
        [JsonPropertyName("label")] public string Label { get; set; }
        [JsonPropertyName("unit")] public string Unit { get; set; }
        [JsonPropertyName("centerText")] public string CenterText { get; set; }
        [JsonPropertyName("bindCenter")] public string BindCenter { get; set; }
        [JsonPropertyName("action")] public string Action { get; set; }
        [JsonPropertyName("payload")] public string Payload { get; set; }
        [JsonPropertyName("variant")] public string Variant { get; set; }
        [JsonPropertyName("align")] public string Align { get; set; }
        [JsonPropertyName("weight")] public string Weight { get; set; }
        [JsonPropertyName("color")] public string Color { get; set; }
        [JsonPropertyName("accent")] public string Accent { get; set; }
        [JsonPropertyName("bg")] public string Bg { get; set; }
        [JsonPropertyName("border")] public string Border { get; set; }
        [JsonPropertyName("emptyText")] public string EmptyText { get; set; }
        [JsonPropertyName("size")] public double Size { get; set; }
        [JsonPropertyName("thickness")] public double Thickness { get; set; }
        [JsonPropertyName("value")] public double Value { get; set; }
        [JsonPropertyName("spacing")] public double Spacing { get; set; }
        [JsonPropertyName("padding")] public double Padding { get; set; }
        [JsonPropertyName("radius")] public double Radius { get; set; }
        [JsonPropertyName("height")] public double Height { get; set; }
        [JsonPropertyName("width")] public double Width { get; set; }
        [JsonPropertyName("fillOpacity")] public double FillOpacity { get; set; }
        [JsonPropertyName("columns")] public int Columns { get; set; }
        [JsonPropertyName("maxLines")] public int MaxLines { get; set; }
        [JsonPropertyName("maxItems")] public int MaxItems { get; set; }
        [JsonPropertyName("values")] public List<double> Values { get; set; }
        [JsonPropertyName("child")] public WidgetNode Child { get; set; }
        [JsonPropertyName("children")] public List<WidgetNode> Children { get; set; }
    }

    public sealed class CustomWidgetManifest
    {
        [JsonPropertyName("schemaVersion")] public int SchemaVersion { get; set; } = 1;
        [JsonPropertyName("id")] public string Id { get; set; }
        [JsonPropertyName("name")] public string Name { get; set; }
        [JsonPropertyName("description")] public string Description { get; set; }
        [JsonPropertyName("author")] public string Author { get; set; } = "User";
        [JsonPropertyName("version")] public string Version { get; set; } = "1.0.0";
        [JsonPropertyName("width")] public double Width { get; set; } = 280;
        [JsonPropertyName("height")] public double Height { get; set; } = 160;
        [JsonPropertyName("cornerRadius")] public double CornerRadius { get; set; } = 22;
        [JsonPropertyName("refreshSeconds")] public int RefreshSeconds { get; set; } = 5;
        [JsonPropertyName("permissions")] public WidgetPermissionFlags Permissions { get; set; } = new WidgetPermissionFlags();
        [JsonPropertyName("layout")] public WidgetNode Layout { get; set; }
    }

    public sealed class CustomWidgetUserMeta
    {
        public bool Enabled { get; set; }
        public double PosX { get; set; } = -1;
        public double PosY { get; set; } = -1;
        public bool GrantNetwork { get; set; }
        public bool GrantSystemStats { get; set; }
        public bool GrantClipboardRead { get; set; }
        public string StorageJson { get; set; } = "{}";
    }

    public sealed class CustomWidgetPackage
    {
        public CustomWidgetManifest Manifest { get; set; }
        public string ManifestJson { get; set; }
        public string LogicJs { get; set; }
        public CustomWidgetUserMeta Meta { get; set; } = new CustomWidgetUserMeta();
        public bool IsBuiltin { get; set; }
        public string FolderPath { get; set; }
    }

    /// <summary>
    /// Strict declarative protocol validator, template binder, and AI bundle parser for zero-WebView
    /// Liquid Glass custom widgets.
    /// </summary>
    public static class CustomWidgetProtocol
    {
        private static readonly Regex IdRegex = new Regex("^[a-z0-9][a-z0-9_-]{1,47}$", RegexOptions.Compiled | RegexOptions.CultureInvariant);
        private static readonly Regex TemplateTokenRegex = new Regex(@"\{\{\s*([a-zA-Z0-9_.\[\]]+)\s*\}\}", RegexOptions.Compiled | RegexOptions.CultureInvariant);

        public static readonly HashSet<string> SupportedNodeTypes = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "vstack", "hstack", "grid", "card", "spacer", "divider",
            "text", "metric", "badge", "progress", "ring", "sparkline", "button", "list",
            "input", "textarea"
        };

        private static readonly Dictionary<string, string> AiNodeTypeAliases = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
        {
            { "column", "vstack" }, { "col", "vstack" }, { "vbox", "vstack" }, { "stack", "vstack" },
            { "row", "hstack" }, { "hbox", "hstack" },
            { "box", "card" }, { "container", "card" }, { "panel", "card" }, { "section", "card" },
            { "label", "text" }, { "heading", "text" }, { "title", "text" }, { "paragraph", "text" },
            { "tag", "badge" }, { "chip", "badge" }, { "pill", "badge" },
            { "btn", "button" },
            { "separator", "divider" }, { "line", "divider" }, { "hr", "divider" },
            { "textbox", "input" }, { "textinput", "input" }, { "textfield", "input" }, { "search", "input" },
            { "editor", "textarea" }, { "multiline", "textarea" }, { "memo", "textarea" }, { "note", "textarea" }
        };

        public static void NormalizeAiManifest(CustomWidgetManifest m)
        {
            if (m == null) return;
            if (m.SchemaVersion <= 0) m.SchemaVersion = 1;
            if (string.IsNullOrWhiteSpace(m.Name)) m.Name = "AI 桌面工具";
            else if (m.Name.Trim().Length > 40) m.Name = m.Name.Trim().Substring(0, 40);
            else m.Name = m.Name.Trim();

            string rawId = (m.Id ?? "").Trim().ToLowerInvariant();
            var sbId = new StringBuilder();
            for (int i = 0; i < rawId.Length && sbId.Length < 44; i++)
            {
                char ch = rawId[i];
                if ((ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9') || ch == '_' || ch == '-')
                    sbId.Append(ch);
                else if (ch == ' ' || ch == '.' || ch == '/')
                    sbId.Append('_');
            }
            string cleanId = sbId.ToString().Trim('_', '-');
            if (cleanId.Length < 2 || !IdRegex.IsMatch(cleanId))
                cleanId = "ai_tool_" + Math.Abs((m.Name + "_" + DateTime.UtcNow.Ticks).GetHashCode()).ToString("x6");
            m.Id = cleanId;

            if (m.Width < 140) m.Width = 280;
            else if (m.Width > 680) m.Width = 680;
            if (m.Height < 80) m.Height = 180;
            else if (m.Height > 560) m.Height = 560;
            if (m.CornerRadius < 8) m.CornerRadius = 22;
            else if (m.CornerRadius > 32) m.CornerRadius = 32;
            if (m.RefreshSeconds < 0) m.RefreshSeconds = 0;
            else if (m.RefreshSeconds > 3600) m.RefreshSeconds = 3600;
            if (m.Permissions == null) m.Permissions = new WidgetPermissionFlags();
            if (m.Permissions.AllowedDomains == null) m.Permissions.AllowedDomains = new List<string>();
            if (!m.Permissions.Network) m.Permissions.AllowedDomains.Clear();

            NormalizeNodeAliases(m.Layout, 0);
        }

        private static void NormalizeNodeAliases(WidgetNode node, int depth)
        {
            if (node == null || depth > 12) return;
            if (!string.IsNullOrWhiteSpace(node.Type))
            {
                string t = node.Type.Trim();
                if (!SupportedNodeTypes.Contains(t) && AiNodeTypeAliases.TryGetValue(t, out string mapped))
                    node.Type = mapped;
            }
            if (node.Child != null) NormalizeNodeAliases(node.Child, depth + 1);
            if (node.Children != null)
            {
                for (int i = 0; i < node.Children.Count; i++)
                    NormalizeNodeAliases(node.Children[i], depth + 1);
            }
        }

        private static readonly JsonSerializerOptions JsonOpts = new JsonSerializerOptions
        {
            PropertyNameCaseInsensitive = true,
            AllowTrailingCommas = true,
            ReadCommentHandling = JsonCommentHandling.Skip,
            WriteIndented = true
        };

        public static CustomWidgetManifest ParseManifest(string json, out string error)
        {
            error = "";
            if (string.IsNullOrWhiteSpace(json))
            {
                error = "manifest.json 不能为空";
                return null;
            }
            try
            {
                var m = JsonSerializer.Deserialize<CustomWidgetManifest>(json, JsonOpts);
                if (m == null)
                {
                    error = "无法解析 manifest.json 对象";
                    return null;
                }
                return m;
            }
            catch (Exception ex)
            {
                error = "manifest.json JSON 解析失败：" + ex.Message;
                return null;
            }
        }

        public static string SerializeManifest(CustomWidgetManifest manifest)
        {
            return JsonSerializer.Serialize(manifest, JsonOpts);
        }

        public static bool ValidateManifest(CustomWidgetManifest m, out List<string> errors)
        {
            errors = new List<string>();
            if (m == null)
            {
                errors.Add("manifest 对象为空");
                return false;
            }
            if (string.IsNullOrWhiteSpace(m.Id) || !IdRegex.IsMatch(m.Id.Trim()))
                errors.Add("id 必须是 2-48 位小写字母、数字、下划线或连字符（例如 my_clock_01）");
            if (string.IsNullOrWhiteSpace(m.Name) || m.Name.Trim().Length > 40)
                errors.Add("name 不能为空且长度需 <= 40 字符");
            if (m.Width < 140 || m.Width > 680)
                errors.Add("width 必须在 [140, 680] 范围内");
            if (m.Height < 80 || m.Height > 560)
                errors.Add("height 必须在 [80, 560] 范围内");
            if (m.RefreshSeconds < 0 || m.RefreshSeconds > 3600)
                errors.Add("refreshSeconds 必须在 [0, 3600] 范围内");

            if (m.Permissions != null && m.Permissions.AllowedDomains != null)
            {
                for (int i = 0; i < m.Permissions.AllowedDomains.Count; i++)
                {
                    string dom = (m.Permissions.AllowedDomains[i] ?? "").Trim().ToLowerInvariant();
                    if (string.IsNullOrEmpty(dom) || !IsSafePublicDomain(dom))
                        errors.Add("allowedDomains 包含不安全或无效的域名：" + dom);
                }
            }

            if (m.Layout == null)
            {
                errors.Add("layout 根节点不能为空");
            }
            else
            {
                int nodeCount = 0;
                ValidateNode(m.Layout, 1, ref nodeCount, errors);
            }

            return errors.Count == 0;
        }

        private static void ValidateNode(WidgetNode node, int depth, ref int nodeCount, List<string> errors)
        {
            if (node == null) return;
            nodeCount++;
            if (nodeCount > 120)
            {
                if (errors.Count < 8) errors.Add("layout 节点总数超过上限 120");
                return;
            }
            if (depth > 10)
            {
                if (errors.Count < 8) errors.Add("layout 嵌套深度超过上限 10");
                return;
            }
            if (string.IsNullOrWhiteSpace(node.Type) || !SupportedNodeTypes.Contains(node.Type.Trim()))
            {
                errors.Add("不支持的控件 type：" + (node.Type ?? "(null)"));
            }
            if (node.Child != null)
                ValidateNode(node.Child, depth + 1, ref nodeCount, errors);
            if (node.Children != null)
            {
                for (int i = 0; i < node.Children.Count; i++)
                    ValidateNode(node.Children[i], depth + 1, ref nodeCount, errors);
            }
        }

        public static bool IsSafePublicDomain(string host)
        {
            if (string.IsNullOrWhiteSpace(host)) return false;
            string h = host.Trim().ToLowerInvariant();
            if (h == "localhost" || h.EndsWith(".local", StringComparison.Ordinal) || h.EndsWith(".internal", StringComparison.Ordinal))
                return false;
            if (IPAddress.TryParse(h, out IPAddress ip))
                return false; // Reject raw IP literals to prevent local/SSRF access
            return h.IndexOf('.') > 0 && h.IndexOf('/') < 0 && h.IndexOf(':') < 0;
        }

        public static bool TryResolvePath(JsonElement root, string path, out JsonElement found)
        {
            found = default;
            if (root.ValueKind == JsonValueKind.Undefined || root.ValueKind == JsonValueKind.Null || string.IsNullOrWhiteSpace(path))
                return false;

            string[] parts = path.Split('.');
            JsonElement cur = root;
            for (int i = 0; i < parts.Length; i++)
            {
                string part = parts[i].Trim();
                if (string.IsNullOrEmpty(part)) return false;

                int br = part.IndexOf('[');
                if (br >= 0 && part.EndsWith("]", StringComparison.Ordinal))
                {
                    string prop = part.Substring(0, br);
                    string idxStr = part.Substring(br + 1, part.Length - br - 2);
                    if (!string.IsNullOrEmpty(prop))
                    {
                        if (cur.ValueKind != JsonValueKind.Object || !TryGetPropInsensitive(cur, prop, out cur))
                            return false;
                    }
                    if (!int.TryParse(idxStr, out int arrIdx) || cur.ValueKind != JsonValueKind.Array || arrIdx < 0 || arrIdx >= cur.GetArrayLength())
                        return false;
                    cur = cur[arrIdx];
                }
                else
                {
                    if (cur.ValueKind != JsonValueKind.Object || !TryGetPropInsensitive(cur, part, out cur))
                        return false;
                }
            }
            found = cur;
            return true;
        }

        private static bool TryGetPropInsensitive(JsonElement obj, string name, out JsonElement val)
        {
            if (obj.TryGetProperty(name, out val)) return true;
            foreach (JsonProperty p in obj.EnumerateObject())
            {
                if (string.Equals(p.Name, name, StringComparison.OrdinalIgnoreCase))
                {
                    val = p.Value;
                    return true;
                }
            }
            val = default;
            return false;
        }

        public static string ResolveTemplate(string template, JsonElement stateRoot)
        {
            if (string.IsNullOrEmpty(template)) return "";
            if (template.IndexOf("{{", StringComparison.Ordinal) < 0) return template;
            return TemplateTokenRegex.Replace(template, delegate(Match m)
            {
                string key = m.Groups[1].Value;
                if (TryResolvePath(stateRoot, key, out JsonElement el))
                    return ElementToDisplayString(el);
                return "";
            });
        }

        public static string ElementToDisplayString(JsonElement el)
        {
            switch (el.ValueKind)
            {
                case JsonValueKind.String: return el.GetString() ?? "";
                case JsonValueKind.Number:
                    if (el.TryGetInt64(out long lv)) return lv.ToString(CultureInfo.InvariantCulture);
                    return el.GetDouble().ToString("0.##", CultureInfo.InvariantCulture);
                case JsonValueKind.True: return "true";
                case JsonValueKind.False: return "false";
                default: return "";
            }
        }

        public static double ResolveNumber(JsonElement stateRoot, string bindPath, double fallback)
        {
            if (!string.IsNullOrWhiteSpace(bindPath) && TryResolvePath(stateRoot, bindPath, out JsonElement el))
            {
                if (el.ValueKind == JsonValueKind.Number && el.TryGetDouble(out double d)) return d;
                if (el.ValueKind == JsonValueKind.String && double.TryParse(el.GetString(), NumberStyles.Any, CultureInfo.InvariantCulture, out double ds)) return ds;
            }
            return fallback;
        }

        public static List<double> ResolveNumberArray(JsonElement stateRoot, string bindPath, List<double> fallback)
        {
            if (!string.IsNullOrWhiteSpace(bindPath) && TryResolvePath(stateRoot, bindPath, out JsonElement el) && el.ValueKind == JsonValueKind.Array)
            {
                var list = new List<double>();
                foreach (JsonElement item in el.EnumerateArray())
                {
                    if (item.ValueKind == JsonValueKind.Number && item.TryGetDouble(out double d))
                        list.Add(d);
                    if (list.Count >= 64) break;
                }
                return list;
            }
            return fallback ?? new List<double>();
        }

        public static bool TryParseAiGeneratedBundle(string rawResponse, out string manifestJson, out string logicJs, out string error)
        {
            manifestJson = "";
            logicJs = "";
            error = "";
            if (string.IsNullOrWhiteSpace(rawResponse))
            {
                error = "输入内容为空";
                return false;
            }

            string trimmed = rawResponse.Trim();

            // 1. Try direct combined JSON object { "manifest": {...}, "logicJs": "..." } or embedded balanced JSON
            if (TryExtractCombinedWrapper(trimmed, out manifestJson, out logicJs))
                return true;

            // 2. Markdown fenced code blocks (supports ```json, ```jsonc, ```js, ```javascript, ```ts, or untagged ```)
            var fenceRegex = new Regex(@"```([a-zA-Z0-9_.-]*)[ \t]*\r?\n([\s\S]*?)```", RegexOptions.Compiled);
            foreach (Match m in fenceRegex.Matches(trimmed))
            {
                string lang = (m.Groups[1].Value ?? "").Trim().ToLowerInvariant();
                string code = m.Groups[2].Value.Trim();
                if (string.IsNullOrWhiteSpace(code)) continue;

                if (lang == "json" || lang == "jsonc" || lang == "manifest.json" || (string.IsNullOrEmpty(lang) && code.StartsWith("{", StringComparison.Ordinal)))
                {
                    if (TryExtractCombinedWrapper(code, out string m2, out string j2))
                    {
                        manifestJson = m2;
                        logicJs = j2;
                        return true;
                    }
                    if (string.IsNullOrEmpty(manifestJson) && code.StartsWith("{", StringComparison.Ordinal))
                    {
                        manifestJson = code;
                    }
                }
                else if (lang == "js" || lang == "javascript" || lang == "ts" || lang == "typescript" || lang == "logic.js" ||
                    (string.IsNullOrEmpty(lang) && (code.Contains("function render") || code.Contains("function onAction") || code.Contains("render("))))
                {
                    if (string.IsNullOrEmpty(logicJs))
                        logicJs = code;
                }
            }

            // 3. Fallback: scan for any balanced JSON object containing "layout" (even if surrounded by prose without fences)
            if (string.IsNullOrWhiteSpace(manifestJson))
            {
                foreach (string candidate in EnumerateBalancedJsonObjects(trimmed))
                {
                    if (TryExtractCombinedWrapper(candidate, out string m3, out string j3))
                    {
                        manifestJson = m3;
                        logicJs = j3;
                        return true;
                    }
                    if (candidate.Contains("\"layout\"", StringComparison.OrdinalIgnoreCase))
                    {
                        manifestJson = candidate;
                        break;
                    }
                }
            }

            // 4. Fallback for un-fenced JS following manifest JSON
            if (!string.IsNullOrWhiteSpace(manifestJson) && string.IsNullOrWhiteSpace(logicJs))
            {
                int fnIdx = trimmed.IndexOf("function render", StringComparison.Ordinal);
                if (fnIdx >= 0)
                {
                    string tail = trimmed.Substring(fnIdx).Trim();
                    int closeFence = tail.IndexOf("```", StringComparison.Ordinal);
                    if (closeFence > 0) tail = tail.Substring(0, closeFence).Trim();
                    logicJs = tail;
                }
            }

            if (string.IsNullOrWhiteSpace(manifestJson))
            {
                string preview = trimmed.Length > 120 ? trimmed.Substring(0, 120).Replace("\r", " ").Replace("\n", " ") + "..." : trimmed.Replace("\r", " ").Replace("\n", " ");
                error = "未找到有效的 manifest.json（请确保包含 ```json 和 ```js 代码块）。返回片段：" + preview;
                return false;
            }
            if (string.IsNullOrWhiteSpace(logicJs))
            {
                logicJs = "function render(ctx) { return {}; }";
            }
            return true;
        }

        private static bool TryExtractCombinedWrapper(string text, out string manifestJson, out string logicJs)
        {
            manifestJson = "";
            logicJs = "";
            if (string.IsNullOrWhiteSpace(text)) return false;

            string candidate = text.Trim();
            if (!candidate.StartsWith("{", StringComparison.Ordinal))
            {
                int firstBrace = candidate.IndexOf('{');
                int lastBrace = candidate.LastIndexOf('}');
                if (firstBrace < 0 || lastBrace <= firstBrace) return false;
                candidate = candidate.Substring(firstBrace, lastBrace - firstBrace + 1);
            }

            try
            {
                using var doc = JsonDocument.Parse(candidate, new JsonDocumentOptions { AllowTrailingCommas = true, CommentHandling = JsonCommentHandling.Skip });
                if (doc.RootElement.ValueKind != JsonValueKind.Object) return false;
                if (!TryGetPropInsensitive(doc.RootElement, "manifest", out JsonElement manEl)) return false;

                manifestJson = manEl.ValueKind == JsonValueKind.String
                    ? (manEl.GetString() ?? "")
                    : JsonSerializer.Serialize(manEl, JsonOpts);

                JsonElement jsEl;
                if (TryGetPropInsensitive(doc.RootElement, "logicJs", out jsEl)
                    || TryGetPropInsensitive(doc.RootElement, "logic_js", out jsEl)
                    || TryGetPropInsensitive(doc.RootElement, "logic.js", out jsEl)
                    || TryGetPropInsensitive(doc.RootElement, "logic", out jsEl)
                    || TryGetPropInsensitive(doc.RootElement, "js", out jsEl)
                    || TryGetPropInsensitive(doc.RootElement, "script", out jsEl))
                {
                    logicJs = jsEl.ValueKind == JsonValueKind.String ? (jsEl.GetString() ?? "") : "";
                }

                if (!string.IsNullOrWhiteSpace(manifestJson))
                {
                    if (string.IsNullOrWhiteSpace(logicJs))
                        logicJs = "function render(ctx) { return {}; }";
                    return true;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("CustomWidgetProtocol.TryExtractBundleJson", diagEx); }
            return false;
        }

        private static IEnumerable<string> EnumerateBalancedJsonObjects(string text)
        {
            if (string.IsNullOrEmpty(text)) yield break;
            int depth = 0;
            int start = -1;
            bool inStr = false;
            bool esc = false;
            for (int i = 0; i < text.Length; i++)
            {
                char c = text[i];
                if (inStr)
                {
                    if (esc) { esc = false; continue; }
                    if (c == '\\') { esc = true; continue; }
                    if (c == '"') inStr = false;
                    continue;
                }
                if (c == '"') { inStr = true; continue; }
                if (c == '{')
                {
                    if (depth == 0) start = i;
                    depth++;
                }
                else if (c == '}' && depth > 0)
                {
                    depth--;
                    if (depth == 0 && start >= 0)
                    {
                        yield return text.Substring(start, i - start + 1);
                        start = -1;
                    }
                }
            }
        }

        public static string BuildAiSystemPrompt()
        {
            return
                "你是 DeskPilot 原生液态玻璃桌面小工具设计师（零 WebView，纯原生 WPF 声明式积木 + QuickJS ES2020 沙箱）。\n" +
                "请严格只输出以下两个 Markdown 代码块，不要输出额外解释：\n" +
                "```json\n" +
                "{ \"schemaVersion\": 1, \"id\": \"tool_id\", \"name\": \"中文标题\", \"description\": \"简短说明\", \"width\": 320, \"height\": 280, \"cornerRadius\": 22, \"refreshSeconds\": 0, \"permissions\": {\"network\": false, \"allowedDomains\": [], \"systemStats\": false, \"clipboardRead\": false}, \"layout\": { ... } }\n" +
                "```\n" +
                "```js\n" +
                "function render(ctx) { return { ... }; }\n" +
                "function onAction(action, payload, ctx) { return { storage: { ... }, state: { ... } }; }\n" +
                "```\n" +
                "1. manifest.json 规则：\n" +
                "   - id: 2-48位小写字母/数字/下划线；width: 160..540，height: 90..460，refreshSeconds: 0..3600（纯交互/记事本/待办请设为 0 以实现 0% 待机占用）。\n" +
                "   - layout 仅允许以下 16 种原生控件 type：\n" +
                "     vstack(spacing,align,children), hstack(spacing,align,children), grid(columns,spacing,children),\n" +
                "     card(padding,radius,bg,border,child/children), spacer(size), divider(color),\n" +
                "     text(text,bind,size,weight,color,align,maxLines), metric(value,bind,unit,label,accent),\n" +
                "     badge(text,bind,bg,color), progress(value,bind,label,accent,height),\n" +
                "     ring(value,bind,label,centerText,bindCenter,size,thickness,accent),\n" +
                "     sparkline(values,bind,accent,height,fillOpacity),\n" +
                "     button(text,action,payload,accent,variant),\n" +
                "     list(bind,action,emptyText,maxItems)（bind 指向数组 [{title,subtitle,badge,action,payload}]）,\n" +
                "     input(name,bind,placeholder,action,submitText)（单行玻璃输入框，回车或点击 submitText 按钮会调用 onAction(action, 输入内容, ctx)）,\n" +
                "     textarea(name,bind,placeholder,action,height)（多行玻璃记事本输入框，失焦自动调用 onAction(action, 文本, ctx)）。\n" +
                "   - 按钮读取输入框内容：如果 input/textarea 设置了 name:\"note\"，按钮设置 payload:\"@note\"（或 \"@input\" 读取首个输入框），点击按钮时会自动把当前输入框实时文字作为 payload 传给 onAction！\n" +
                "   - 文本支持 {{key}} 模板绑定；液态玻璃深色半透底面默认使用浅色字(#FFFFFF/#E2E8F0)和半透卡片(#24FFFFFF)。\n" +
                "2. logic.js 规则（纯 ES2020，禁用 DOM/window/fetch/require/import）：\n" +
                "   - 必须定义 function render(ctx) { return { ... }; }\n" +
                "   - 交互工具请定义 function onAction(action, payload, ctx) { ... return { storage: nextStorage, state: render({ now: ctx.now, storage: nextStorage }) }; }\n" +
                "   - ctx.storage 会自动持久化保存到本机，适合记事本、待办、打卡、倒计时等；ctx.now 提供 {iso, unix, year, month, day, hour, minute, second, weekday}。";
        }

        public static string BuildWebAiUserPrompt(string userIdea)
        {
            return BuildAiSystemPrompt() + "\n\n用户想要制作的桌面小组件需求：\n" + (userIdea ?? "").Trim();
        }
    }
}
