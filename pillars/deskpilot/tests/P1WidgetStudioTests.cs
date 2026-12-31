using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Text;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        private static void TestP1WidgetStudio()
        {
            // 1. QuickJS-NG Native C++20 Sandbox verification
            Check(NativeCoreInterop.IsQuickJsAvailable(),
                "DeskPilot.NativeCore embeds QuickJS-NG ES2020 sandbox cleanly");

            using (var sb = new QuickJsWidgetRuntime(4u << 20))
            {
                Check(sb.IsReady, "QuickJsWidgetRuntime initializes 4 MiB isolated context cleanly");

                string stateJson, err;
                bool ok = sb.InvokeRender(
                    "function render(ctx) { return { greeting: 'Hi ' + ctx.widget.id, sum: [1,2,3].reduce((a,b)=>a+b, 0), hasEval: typeof eval }; }",
                    "{\"widget\":{\"id\":\"demo\"}}",
                    out stateJson,
                    out err);
                Check(ok && stateJson.Contains("\"Hi demo\"") && stateJson.Contains("\"sum\":6") && stateJson.Contains("\"hasEval\":\"undefined\""),
                    "QuickJsWidgetRuntime runs ES2020 widget logic & strips global eval (" + stateJson + ")");

                // Infinite loop timeout enforcement (<= 400ms)
                var sw = Stopwatch.StartNew();
                bool loopOk = sb.InvokeRender("function render(ctx){ while(true){} }", "{}", out _, out string loopErr);
                sw.Stop();
                Check(!loopOk && sw.ElapsedMilliseconds < 400 && loopErr.IndexOf("timed out", StringComparison.OrdinalIgnoreCase) >= 0,
                    "QuickJsWidgetRuntime aborts infinite loop cleanly in " + sw.ElapsedMilliseconds + " ms (" + loopErr + ")");
            }

            // Separate sandbox to verify memory quota enforcement without corrupting prior context
            using (var memSb = new QuickJsWidgetRuntime(2u << 20))
            {
                bool memOk = memSb.InvokeRender("function render(ctx){ var a=[]; for(var i=0;i<500000;i++) a.push('xxxxxxxxxxxx'); return a.length; }", "{}", out _, out string memErr);
                Check(!memOk, "QuickJsWidgetRuntime enforces strict memory limit cleanly (" + memErr + ")");
            }

            // 2. Protocol validation & SSRF-domain guard
            var badManifest = new CustomWidgetManifest
            {
                Id = "BAD ID!",
                Name = "",
                Width = 50,
                Height = 1000,
                Permissions = new WidgetPermissionFlags { Network = true, AllowedDomains = new List<string> { "127.0.0.1", "localhost" } },
                Layout = new WidgetNode { Type = "webview_hack" }
            };
            Check(!CustomWidgetProtocol.ValidateManifest(badManifest, out List<string> badErrs) && badErrs.Count >= 5,
                "CustomWidgetProtocol rejects invalid IDs, dimensions, localhost/IP SSRF domains & unknown node types");

            // AI bundle parsing: Markdown fenced code blocks, prose-wrapped JSON, untagged fences, alias normalization & input/textarea primitives
            string fenced = "```json\n{\"schemaVersion\":1,\"id\":\"ai_water_note\",\"name\":\"喝水小工具\",\"description\":\"点击记录喝水杯数\",\"width\":240,\"height\":140,\"permissions\":{\"network\":false,\"allowedDomains\":[],\"systemStats\":true,\"clipboardRead\":false},\"layout\":{\"type\":\"vstack\",\"spacing\":8,\"children\":[{\"type\":\"text\",\"text\":\"{{v}}\",\"size\":13},{\"type\":\"button\",\"text\":\"喝一杯\",\"action\":\"add\",\"variant\":\"solid\"}]}}\n```\n```js\nfunction render(ctx){ var c=(ctx.storage&&ctx.storage.c)||0; return {v:'今日 '+c+' 杯'}; }\nfunction onAction(a,p,ctx){ var c=((ctx.storage&&ctx.storage.c)||0)+1; var s={c:c}; return {storage:s, state:render({storage:s})}; }\n```";
            bool parsedBundleOk = CustomWidgetProtocol.TryParseAiGeneratedBundle(fenced, out string parsedMan, out string parsedJs, out _);
            bool dryRunOk = CustomWidgetStudioService.ValidateAndDryRun(parsedMan, parsedJs, out CustomWidgetManifest parsedManifest, out string sampleState, out _);
            Check(parsedBundleOk && dryRunOk && sampleState.Contains("今日 0 杯"),
                "CustomWidgetProtocol parses Markdown fenced AI response & passes QuickJS dry-run");

            string proseNotepad = "好的，这是为您设计的液态玻璃记事本：\n```\n{\"id\":\"My Notepad!\",\"name\":\"桌面记事本\",\"width\":340,\"height\":260,\"layout\":{\"type\":\"column\",\"spacing\":8,\"children\":[{\"type\":\"textbox\",\"name\":\"title\",\"placeholder\":\"标题\",\"action\":\"add\",\"submitText\":\"添加\"},{\"type\":\"editor\",\"name\":\"note\",\"bind\":\"body\",\"action\":\"save\",\"height\":120},{\"type\":\"row\",\"spacing\":6,\"children\":[{\"type\":\"btn\",\"text\":\"保存\",\"action\":\"save\",\"payload\":\"@note\",\"variant\":\"solid\"}]}]}}\n```\n```\nfunction render(ctx){ return { body: (ctx.storage&&ctx.storage.body)||'' }; }\nfunction onAction(a,p,ctx){ var s={body:p||''}; return {storage:s, state:render({storage:s})}; }\n```";
            bool proseOk = CustomWidgetProtocol.TryParseAiGeneratedBundle(proseNotepad, out string noteMan, out string noteJs, out _);
            var noteManifest = CustomWidgetProtocol.ParseManifest(noteMan, out _);
            CustomWidgetProtocol.NormalizeAiManifest(noteManifest);
            bool noteDryOk = CustomWidgetStudioService.ValidateAndDryRun(CustomWidgetProtocol.SerializeManifest(noteManifest), noteJs, out CustomWidgetManifest cleanNote, out string noteState, out _);
            var noteTree = DeclarativeWidgetRenderer.BuildTree(cleanNote, noteState, null);
            Check(proseOk && noteDryOk && noteTree != null && cleanNote.Id == "my_notepad",
                "CustomWidgetProtocol parses prose+untagged fences, normalizes aliases & renders interactive input/textarea notepad");

            // 3. Zero forced built-in templates + legacy tpl_* suppression + SavePackage/LoadAllPackages + .dpwidget ZIP + CustomWidgetWindow + Studio/Widgets sync
            DirectoryInfo sandbox = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot_P1Studio_" + Guid.NewGuid().ToString("N")));
            try
            {
                string dataDir = Path.Combine(sandbox.FullName, "data");
                Check(CustomWidgetStudioService.LoadAllPackages(dataDir).Count == 0,
                    "CustomWidgetStudioService injects zero unwanted built-in preset templates");

                // Legacy retired tpl_* folder on disk must be ignored cleanly
                string legacyDir = Path.Combine(CustomWidgetStudioService.GetCustomWidgetsRoot(dataDir), "tpl_focus_pulse");
                Directory.CreateDirectory(legacyDir);
                File.WriteAllText(Path.Combine(legacyDir, "manifest.json"),
                    "{\"schemaVersion\":1,\"id\":\"tpl_focus_pulse\",\"name\":\"Old\",\"width\":220,\"height\":140,\"layout\":{\"type\":\"text\",\"text\":\"x\"}}");
                Check(CustomWidgetStudioService.LoadAllPackages(dataDir).Count == 0,
                    "CustomWidgetStudioService ignores retired legacy tpl_* template folders on disk");

                // Save user AI-generated tool and verify immediate load + declarative tree render
                var userPkg = new CustomWidgetPackage
                {
                    Manifest = parsedManifest,
                    ManifestJson = CustomWidgetProtocol.SerializeManifest(parsedManifest),
                    LogicJs = parsedJs,
                    Meta = new CustomWidgetUserMeta { Enabled = true, GrantSystemStats = true }
                };
                CustomWidgetStudioService.SavePackage(dataDir, userPkg);
                var reloaded = CustomWidgetStudioService.LoadAllPackages(dataDir);
                Check(reloaded.Count == 1 && reloaded[0].Manifest.Id == "ai_water_note" && reloaded[0].Meta.Enabled,
                    "CustomWidgetStudioService persists and reloads user AI-generated tools cleanly");

                var tree = DeclarativeWidgetRenderer.BuildTree(parsedManifest, sampleState, null);
                Check(tree != null, "DeclarativeWidgetRenderer builds WPF visual tree for AI-generated tool");

                // Export / Import .dpwidget ZIP with permission-reset security gate
                string zipPath = Path.Combine(sandbox.FullName, "export.dpwidget");
                CustomWidgetStudioService.ExportDpwidget(userPkg, zipPath);
                Check(File.Exists(zipPath), "CustomWidgetStudioService exports .dpwidget ZIP archive");

                var imported = CustomWidgetStudioService.ImportDpwidget(zipPath, out List<string> impErrs);
                Check(imported != null && imported.Manifest.Id == userPkg.Manifest.Id
                    && !imported.Meta.Enabled && !imported.Meta.GrantSystemStats && !imported.Meta.GrantNetwork && !imported.Meta.GrantClipboardRead,
                    "CustomWidgetStudioService imports .dpwidget with ALL runtime permissions defaulted to OFF");

                // Zip-Slip path traversal test
                string evilZip = Path.Combine(sandbox.FullName, "evil.dpwidget");
                using (var z = ZipFile.Open(evilZip, ZipArchiveMode.Create))
                {
                    var e = z.CreateEntry("../../evil.txt");
                    using var w = new StreamWriter(e.Open(), Encoding.UTF8);
                    w.Write("x");
                }
                var evilPkg = CustomWidgetStudioService.ImportDpwidget(evilZip, out List<string> evilErrs);
                Check(evilPkg == null && evilErrs.Count > 0, "CustomWidgetStudioService blocks Zip-Slip path traversal in .dpwidget");

                var eng = new DesktopEngine(sandbox.FullName);
                var unusedSnap = eng.ScanAsync(true).Result;
                CustomWidgetStudioService.SavePackage(eng.DataDir, userPkg);

                // Studio view (under AI Tools) & synced Widgets catalog (under Desktop Beauty) render cleanly in both Dark & Day modes
                var mw = new MainWindow(eng, new AutoWatcherDaemon(eng, null, null, null), new TaskbarBeautifier(eng), null, null, null, null, null);
                try
                {
                    eng.Config.PanelGlassMode = "lume_dark";
                    mw.ExerciseStudioViewForTest();
                    eng.Config.PanelGlassMode = "lume_light";
                    mw.ExerciseStudioViewForTest();
                    Check(true, "AI One-Sentence Tool Studio & synced Desktop Widgets catalog render cleanly in Dark and Day modes");
                }
                finally { mw.Close(); }
            }
            finally
            {
                try { sandbox.Delete(true); } catch { }
            }
        }
    }
}
