// Inbox .NET Framework, C# 5. No payload name or destination comes from the command line.
using System;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Security.Cryptography;
using System.Threading;

static class Package
{
    internal const string Product = "Any App, Any Speaker";
    internal const string Folder = "AnyAppAnySpeaker";
    internal const string Tray = "any-app-any-speaker-tray.exe";
    internal const string Daemon = "audio-routed.exe";
    internal const string Media = "aaas-media.exe";
    static readonly string[] Files = { Tray, Daemon, "audio-route.exe", Media };
    static readonly Assembly Source = Assembly.GetExecutingAssembly();

    internal static string Destination
    {
        get { return Path.Combine(KnownFolder(Environment.SpecialFolder.LocalApplicationData), Folder); }
    }

    static string KnownFolder(Environment.SpecialFolder folder)
    {
        string path = Environment.GetFolderPath(folder, Environment.SpecialFolderOption.DoNotVerify);
        if (String.IsNullOrEmpty(path)) throw new IOException("Missing Windows folder.");
        return path;
    }

    // The elevated firewall action also calls this before inspecting an installed file.
    internal static void RequireLocalPath(string path)
    {
        if (path.Length < 3 || path[1] != ':' || path[2] != '\\' || path.Contains("%") ||
            new DriveInfo(Path.GetPathRoot(path)).DriveType != DriveType.Fixed)
            throw new IOException("Expected a local Windows profile.");
        // Inspect ancestors first so even checking attributes cannot traverse a junction.
        CheckAncestors(path);
    }

    static void CheckAncestors(string path)
    {
        string parent = Path.GetDirectoryName(path);
        if (parent != null) CheckAncestors(parent);
        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("Unexpected link.");
    }

    static string Hash(Stream input)
    {
        using (var sha = SHA256.Create())
            return BitConverter.ToString(sha.ComputeHash(input)).Replace("-", "");
    }

    static string[] Manifest()
    {
        using (var input = new StreamReader(Source.GetManifestResourceStream("payload.sha256")))
            return input.ReadToEnd().Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries);
    }

    internal static bool Matches(string directory, string file)
    {
        string path = Path.Combine(directory, file);
        RequireLocalPath(path);
        using (var input = File.OpenRead(path))
            return Manifest().Contains(Hash(input) + "  " + file);
    }

    internal static void Verify()
    {
        string[] expected = Manifest();
        if (expected.Length != Files.Length || Source.GetManifestResourceNames().Length != Files.Length + 1)
            throw new InvalidDataException();
        foreach (var file in Files)
            using (var input = Source.GetManifestResourceStream(file))
                if (input == null || !expected.Contains(Hash(input) + "  " + file))
                    throw new InvalidDataException();
    }

    internal static void RequireStopped()
    {
        Mutex tray;
        if (Mutex.TryOpenExisting(@"Local\AnyAppAnySpeaker.Tray", out tray))
        {
            tray.Dispose();
            throw new InvalidOperationException("Right-click the app in the notification area, choose Quit, then try again.");
        }
    }

    internal static bool Current(string dest)
    {
        RequireLocalPath(dest);
        foreach (string item in Directory.GetFileSystemEntries(dest))
        {
            RequireLocalPath(item);
            if (!Files.Contains(Path.GetFileName(item)) || !File.Exists(item))
                throw new InvalidOperationException("Unexpected files in Local AppData's AnyAppAnySpeaker folder. Nothing was replaced. Ask your administrator to check that folder.");
        }
        return Files.All(f => File.Exists(Path.Combine(dest, f)) && Matches(dest, f));
    }

    static void Extract(string stage)
    {
        RequireLocalPath(stage);
        foreach (string file in Files)
        {
            using (var input = Source.GetManifestResourceStream(file))
            using (var output = new FileStream(Path.Combine(stage, file), FileMode.CreateNew))
                input.CopyTo(output);
            if (!Matches(stage, file)) throw new InvalidDataException();
        }
    }

    // Only swap a dedicated app directory. Keep any pre-existing, unmanaged
    // version intact; the app's settings and pairings live elsewhere.
    internal static void Install()
    {
        Verify();
        string dest = Destination;
        RequireLocalPath(Path.GetDirectoryName(dest));
        bool previous = Directory.Exists(dest);
        if (previous && Current(dest)) return;
        RequireStopped();
        if (previous)
        {
            foreach (string file in Directory.GetFiles(dest))
                using (File.Open(file, FileMode.Open, FileAccess.ReadWrite, FileShare.None)) { }
        }

        string id = Guid.NewGuid().ToString("N");
        string stage = dest + ".install-" + id;
        string backup = dest + ".previous-" + id;
        Directory.CreateDirectory(stage);
        try
        {
            Extract(stage);
            if (previous) Directory.Move(dest, backup);
            try { Directory.Move(stage, dest); }
            catch
            {
                if (previous) Directory.Move(backup, dest);
                throw;
            }
        }
        finally
        {
            if (Directory.Exists(stage))
            {
                RequireLocalPath(stage);
                foreach (string file in Files) File.Delete(Path.Combine(stage, file));
                Directory.Delete(stage);
            }
        }
    }

    internal static string ShortcutPath(Environment.SpecialFolder folder)
    {
        return Path.Combine(KnownFolder(folder), Product + ".lnk");
    }

    internal static void Shortcut(Environment.SpecialFolder folder, string arguments)
    {
        string link = ShortcutPath(folder);
        string tray = Path.Combine(Destination, Tray);
        Directory.CreateDirectory(Path.GetDirectoryName(link));
        dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
        if (File.Exists(link))
        {
            dynamic existing = shell.CreateShortcut(link);
            if (!String.Equals((string)existing.TargetPath, tray, StringComparison.OrdinalIgnoreCase) ||
                (string)existing.Arguments != arguments) throw new IOException("Different shortcut.");
            return;
        }
        string temp = Path.Combine(Path.GetDirectoryName(link), Guid.NewGuid().ToString("N") + ".lnk");
        try
        {
            dynamic shortcut = shell.CreateShortcut(temp);
            shortcut.TargetPath = tray;
            shortcut.WorkingDirectory = Destination;
            shortcut.Arguments = arguments;
            shortcut.Save();
            File.Move(temp, link);
        }
        finally { File.Delete(temp); }
    }
}
