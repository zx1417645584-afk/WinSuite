using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using System.Windows.Threading;

namespace DeskPilot
{
    internal static class WallpaperImports
    {
        private static readonly string index = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
            "DeskPilot", "WallpaperProfiles", "imports.json");
        private static readonly string libraries = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
            "DeskPilot", "WallpaperProfiles", "libraries.json");
        private static readonly string[] mediaExts = new[] { ".pkg", ".mp4", ".webm", ".mkv", ".mov", ".avi", ".wmv", ".m4v", ".html", ".htm" };

        internal static string[] ReadFolders(string source = null)
        {
            string path = source ?? index;
            if (!File.Exists(path)) return new string[0];
            return WallpaperSettings.Read(path).Keys.ToArray();
        }

        internal static string[] ReadLibraries(string source = null)
        {
            string path = source ?? libraries;
            if (!File.Exists(path)) return new string[0];
            return WallpaperSettings.Read(path).Keys.ToArray();
        }

        internal static void Add(string project, string destination = null)
        {
            if (string.IsNullOrWhiteSpace(project) || !File.Exists(project))
                throw new InvalidDataException("所选文件不存在。");

            string store = destination ?? index;
            string fullPath = Path.GetFullPath(project);
            string fileName = Path.GetFileName(fullPath);
            string ext = Path.GetExtension(fullPath).ToLowerInvariant();
            string folder = Path.GetDirectoryName(fullPath);

            if (fileName.Equals("project.json", StringComparison.OrdinalIgnoreCase))
            {
                var json = WallpaperSettings.Read(fullPath);
                string file = WallpaperSettings.Text(json, "file");
                string type = WallpaperSettings.Text(json, "type").ToLowerInvariant();
                if (type == "") type = "scene";
                bool isPkg;
                string resolved = WallpaperEngineController.ResolveWallpaperContent(folder, type, file, out isPkg);
                bool hasLocal = !string.IsNullOrEmpty(resolved)
                    && (resolved.StartsWith("http:", StringComparison.OrdinalIgnoreCase)
                        || resolved.StartsWith("https:", StringComparison.OrdinalIgnoreCase)
                        || (Path.GetFullPath(resolved).StartsWith(folder + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase)
                            && File.Exists(resolved)));
                if (!hasLocal && !WallpaperEngineController.HasDirectPkgOrMedia(folder))
                    throw new InvalidDataException("项目内找不到壁纸文件，请确认已解压完整目录。");
            }
            else if (!mediaExts.Contains(ext))
            {
                throw new InvalidDataException("请选择壁纸目录中的 project.json、.pkg、视频或网页入口文件。");
            }

            var entries = File.Exists(store) ? WallpaperSettings.Read(store) : new Dictionary<string, object>();
            entries[folder] = true;
            WallpaperSettings.Write(store, entries);
        }

        internal static int AddDirectory(string folder, string destination = null, string libraryDestination = null)
        {
            if (string.IsNullOrWhiteSpace(folder) || !Directory.Exists(folder))
                throw new InvalidDataException("所选目录不存在。");

            string fullDir = Path.GetFullPath(folder).TrimEnd('\\');
            bool isSingleProject = File.Exists(Path.Combine(fullDir, "project.json"))
                || WallpaperEngineController.HasDirectPkgOrMedia(fullDir);

            if (isSingleProject)
            {
                string store = destination ?? index;
                var entries = File.Exists(store) ? WallpaperSettings.Read(store) : new Dictionary<string, object>();
                entries[fullDir] = true;
                WallpaperSettings.Write(store, entries);
                return 1;
            }

            var preview = WallpaperEngineController.ScanDirectories(new[] { fullDir }, null, null);
            string libStore = libraryDestination ?? libraries;
            var libs = File.Exists(libStore) ? WallpaperSettings.Read(libStore) : new Dictionary<string, object>();
            libs[fullDir] = true;
            WallpaperSettings.Write(libStore, libs);
            return preview.Count;
        }

        internal static bool IsImportedFolder(string folder, string source = null)
        {
            if (string.IsNullOrWhiteSpace(folder)) return false;
            string norm;
            try { norm = Path.GetFullPath(folder).TrimEnd('\\'); }
            catch { norm = folder.Trim().TrimEnd('\\'); }
            foreach (string existing in ReadFolders(source))
            {
                if (string.IsNullOrWhiteSpace(existing)) continue;
                string exNorm;
                try { exNorm = Path.GetFullPath(existing).TrimEnd('\\'); }
                catch { exNorm = existing.Trim().TrimEnd('\\'); }
                if (string.Equals(norm, exNorm, StringComparison.OrdinalIgnoreCase)) return true;
            }
            return false;
        }

        internal static bool RemoveFolder(string folder, string destination = null)
        {
            if (string.IsNullOrWhiteSpace(folder)) return false;
            string store = destination ?? index;
            if (!File.Exists(store)) return false;
            string norm;
            try { norm = Path.GetFullPath(folder).TrimEnd('\\'); }
            catch { norm = folder.Trim().TrimEnd('\\'); }

            var entries = WallpaperSettings.Read(store);
            var keysToRemove = new List<string>();
            foreach (string k in entries.Keys)
            {
                if (string.IsNullOrWhiteSpace(k)) continue;
                string kNorm;
                try { kNorm = Path.GetFullPath(k).TrimEnd('\\'); }
                catch { kNorm = k.Trim().TrimEnd('\\'); }
                if (string.Equals(norm, kNorm, StringComparison.OrdinalIgnoreCase))
                    keysToRemove.Add(k);
            }
            if (keysToRemove.Count == 0) return false;
            foreach (string k in keysToRemove) entries.Remove(k);
            WallpaperSettings.Write(store, entries);
            return true;
        }
    }

    public partial class MainWindow
    {
        private readonly List<FileSystemWatcher> _libraryWatchers = new List<FileSystemWatcher>();
        private DispatcherTimer _libraryTimer;
        private bool _editingWallpaper;

        private void ImportWallpaper()
        {
            ImportWallpaperInternalAsync().SafeFireAndForget("MainWindow.ImportWallpaper");
        }

        private async Task ImportWallpaperInternalAsync()
        {
            if (_weBusy || _wallpapers.Busy || _weLoading) return;
            var picker = new Microsoft.Win32.OpenFileDialog {
                Title = "导入本地壁纸 · 支持 project.json / .pkg / 视频 / 网页",
                Filter = "壁纸项目与文件|project.json;*.pkg;*.mp4;*.webm;*.mkv;*.mov;*.html;*.htm|壁纸项目 (project.json)|project.json|Scene 资源包 (*.pkg)|*.pkg|视频与网页|*.mp4;*.webm;*.mkv;*.mov;*.html;*.htm",
                CheckFileExists = true, Multiselect = true
            };
            if (picker.ShowDialog(this) != true) return;
            int imported = 0;
            string error = "";
            _weBusy = true;
            foreach (var path in picker.FileNames)
            {
                try { await Task.Run(delegate { WallpaperImports.Add(path); }); imported++; }
                catch (Exception ex) { error = ex.Message; }
            }
            _weBusy = false;
            if (imported > 0)
            {
                _weTypeFilter = "all";
                _weSearchQuery = "";
                _searchBox.Clear();
                await ReloadWallpaperLibraryAsync();
            }
            SetStatus(imported > 0 ? "已关联 " + imported + " 个壁纸项目，保留原文件位置。 " + error : error);
        }

        private void LinkWallpaperFolder()
        {
            LinkWallpaperFolderInternalAsync().SafeFireAndForget("MainWindow.LinkWallpaperFolder");
        }

        private async Task LinkWallpaperFolderInternalAsync()
        {
            if (_weBusy || _wallpapers.Busy || _weLoading) return;
            var dlg = new Microsoft.Win32.OpenFolderDialog
            {
                Title = "选择 Wallpaper Engine 壁纸下载目录（将自动识别内部所有 Scene / Video / Web / PKG 壁纸并持续监听）"
            };
            if (dlg.ShowDialog() != true || string.IsNullOrWhiteSpace(dlg.FolderName))
                return;
            string selectedPath = dlg.FolderName;
            _weBusy = true;
            int found = 0;
            string error = "";
            try
            {
                found = await Task.Run(delegate { return WallpaperImports.AddDirectory(selectedPath); });
            }
            catch (Exception ex) { error = ex.Message; }
            _weBusy = false;
            if (string.IsNullOrEmpty(error))
            {
                _weTypeFilter = "all";
                _weSearchQuery = "";
                _searchBox.Clear();
                await ReloadWallpaperLibraryAsync();
                SetStatus(found > 0
                    ? string.Format("已关联壁纸目录（识别到 {0} 张壁纸，后续新下载将自动刷新）", found)
                    : "已关联壁纸目录，后续放入或下载的壁纸将自动识别。");
            }
            else
            {
                SetStatus(error);
            }
        }

        private void StopWatchingLibrary()
        {
            if (_libraryTimer != null) _libraryTimer.Stop();
            foreach (var watcher in _libraryWatchers) watcher.Dispose();
            _libraryWatchers.Clear();
        }
        private void WatchLibrary()
        {
            StopWatchingLibrary();
            if (_libraryTimer == null)
            {
                _libraryTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(850) };
                _libraryTimer.Tick += async delegate
                {
                    if (_weBusy || _weLoading || _editingWallpaper || _wallpapers.Busy) return;
                    _libraryTimer.Stop();
                    if (IsVisible && _activeTab == 7) await ReloadWallpaperLibraryAsync();
                };
            }
            foreach (string dir in _weStatus.WorkshopDirs) SubscribeFolder(dir, true);
            foreach (var item in _weItems)
                if (!_weStatus.WorkshopDirs.Contains(Path.GetDirectoryName(item.FolderPath), StringComparer.OrdinalIgnoreCase))
                    SubscribeFolder(item.FolderPath, false);
        }

        private static bool IsWatchedWallpaperEvent(FileSystemEventArgs e)
        {
            if (e == null || e.Name == null) return false;
            string file = Path.GetFileName(e.Name);
            if (file.Equals("project.json", StringComparison.OrdinalIgnoreCase)) return true;
            if (e.ChangeType == WatcherChangeTypes.Changed) return false;
            if (file == e.Name) return true;
            string ext = Path.GetExtension(file).ToLowerInvariant();
            return ext == ".pkg" || ext == ".html" || ext == ".htm" || ext == ".mp4" || ext == ".webm" || ext == ".mkv" || ext == ".mov";
        }

        private void SubscribeFolder(string folder, bool recursive)
        {
            FileSystemWatcher watch = null;
            try
            {
                watch = new FileSystemWatcher(folder) { IncludeSubdirectories = recursive,
                    NotifyFilter = NotifyFilters.FileName | NotifyFilters.DirectoryName | NotifyFilters.LastWrite };
                FileSystemEventHandler changed = delegate(object sender, FileSystemEventArgs e)
                {
                    if (!IsWatchedWallpaperEvent(e)) return;
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (!_libraryWatchers.Contains(watch)) return;
                        _libraryTimer.Stop();
                        _libraryTimer.Start();
                    }));
                };
                watch.Created += changed;
                watch.Deleted += changed;
                watch.Changed += changed;
                watch.Renamed += delegate(object sender, RenamedEventArgs e)
                {
                    changed(sender, e);
                    if (Path.GetFileName(e.OldName).Equals("project.json", StringComparison.OrdinalIgnoreCase))
                        changed(sender, new FileSystemEventArgs(WatcherChangeTypes.Deleted, folder, e.OldName));
                };
                watch.EnableRaisingEvents = true;
                _libraryWatchers.Add(watch);
            }
            catch { if (watch != null) watch.Dispose(); }
        }
    }
}
