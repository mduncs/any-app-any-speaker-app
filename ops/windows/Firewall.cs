// Only these two button actions can request elevation. The elevated instance
// reads a checked binary and talks directly to Windows Firewall. It never
// extracts, launches an app, runs a script, or accepts a path or a port.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net.NetworkInformation;
using System.Reflection;
using System.Security.Principal;
using Microsoft.Win32;

static class Firewall
{
    internal const string Nearby = "--allow-nearby";
    internal const string Remote = "--allow-tailscale";

    internal static bool Elevated()
    {
        using (var identity = WindowsIdentity.GetCurrent())
            return new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator);
    }

    static string UserSid()
    {
        using (var identity = WindowsIdentity.GetCurrent()) return identity.User.Value;
    }

    internal static int Request(string action)
    {
        if (action != Nearby && action != Remote) throw new ArgumentException();
        if (action == Remote && Tunnel() == null) return 2;
        var start = new ProcessStartInfo(Assembly.GetExecutingAssembly().Location, action + " " + UserSid()) {
            Verb = "runas", UseShellExecute = true, WorkingDirectory = Environment.SystemDirectory
        };
        using (var child = Process.Start(start))
        {
            child.WaitForExit();
            return child.ExitCode;
        }
    }

    // A standard user may have supplied a different administrator's credentials.
    // Resolve that user's original profile solely from the machine registry.
    static string InstalledFolder(string sid)
    {
        if (new SecurityIdentifier(sid).Value != sid) throw new ArgumentException();
        using (var key = Registry.LocalMachine.OpenSubKey(
            @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\" + sid))
        {
            var profile = (string)key.GetValue("ProfileImagePath", null, RegistryValueOptions.DoNotExpandEnvironmentNames);
            profile = profile.Replace("%SystemDrive%", Path.GetPathRoot(Environment.SystemDirectory).TrimEnd('\\'));
            return Path.Combine(profile, @"AppData\Local", Package.Folder);
        }
    }

    static string Tunnel()
    {
        var tunnels = NetworkInterface.GetAllNetworkInterfaces()
            .Where(n => n.Description == "Tailscale Tunnel").ToArray();
        return tunnels.Length == 1 && !String.IsNullOrWhiteSpace(tunnels[0].Name) ? tunnels[0].Name : null;
    }

    static dynamic Create(string id)
    {
        return Activator.CreateInstance(Type.GetTypeFromProgID("HNetCfg." + id, true));
    }

    static object Rule(string program, string kind, int profiles, int protocol, string ports,
                       string remote, string local = null, string tunnel = null)
    {
        dynamic r = Create("FWRule");
        r.Name = Package.Product + " - " + kind + (protocol == 6 ? " (TCP)" : " (UDP)");
        r.Grouping = Package.Product;
        r.ApplicationName = program;
        r.Direction = 1; // NET_FW_RULE_DIR_IN
        r.Action = 1;    // NET_FW_ACTION_ALLOW
        r.Profiles = profiles;
        r.Protocol = protocol;
        r.LocalPorts = ports;
        r.RemoteAddresses = remote;
        if (local != null) { r.InterfaceTypes = "LAN"; r.LocalAddresses = local; }
        if (tunnel != null) r.Interfaces = new object[] { tunnel };
        r.EdgeTraversal = false;
        r.Enabled = true;
        return r;
    }

    static string[] Addresses(string list)
    {
        return (list ?? "*").ToLowerInvariant().Split(',').OrderBy(s => s).ToArray();
    }

    // Refuse a name collision rather than overwriting a different rule.
    static bool Equivalent(dynamic a, dynamic b, string tunnel)
    {
        if (tunnel != null)
        {
            var interfaces = a.Interfaces as Array;
            if (interfaces == null || interfaces.Length != 1 || (string)interfaces.GetValue(0) != tunnel) return false;
        }
        return a.Grouping == b.Grouping && String.Equals((string)a.ApplicationName, (string)b.ApplicationName,
            StringComparison.OrdinalIgnoreCase) && a.Direction == b.Direction && a.Action == b.Action &&
            a.Profiles == b.Profiles && a.Protocol == b.Protocol && a.LocalPorts == b.LocalPorts &&
            a.InterfaceTypes == b.InterfaceTypes && !a.EdgeTraversal &&
            Addresses((string)a.RemoteAddresses).SequenceEqual(Addresses((string)b.RemoteAddresses)) &&
            Addresses((string)a.LocalAddresses).SequenceEqual(Addresses((string)b.LocalAddresses));
    }

    internal static int Apply(string action, string sid)
    {
        if (!Elevated() || (action != Nearby && action != Remote)) return 1;
        string directory = InstalledFolder(sid);
        string file = action == Nearby ? Package.Media : Package.Daemon;
        if (!Package.Matches(directory, file)) return 3;
        string program = Path.Combine(directory, file);
        var wanted = new List<object>();
        string tunnel = null;
        if (action == Nearby)
        {
            const int trusted = 1 | 2; // Domain and Private
            const int publicProfile = 4;
            const string link = "169.254.0.0/16";
            wanted.Add(Rule(program, "Nearby", trusted, 17, "47317,47319", "LocalSubnet"));
            wanted.Add(Rule(program, "Nearby", trusted, 6, "47318", "LocalSubnet"));
            // An automatic direct cable often has no gateway and is marked Public.
            // Wired only, link-local sources and destinations; include the exact
            // discovery multicast group on the discovery port only.
            wanted.Add(Rule(program, "Cable discovery", publicProfile, 17, "47317", link, link + ",239.255.173.17"));
            wanted.Add(Rule(program, "Cable", publicProfile, 17, "47319", link, link));
            wanted.Add(Rule(program, "Cable", publicProfile, 6, "47318", link, link));
        }
        else
        {
            tunnel = Tunnel();
            if (tunnel == null) return 2;
            wanted.Add(Rule(program, "Tailscale", 1 | 2 | 4, 6, "47310", "100.64.0.0/10,fd7a:115c:a1e0::/48", null, tunnel));
        }

        dynamic rules = Create("FwPolicy2").Rules;
        var expected = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
        var existing = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
        foreach (dynamic rule in wanted) expected.Add((string)rule.Name, (object)rule);
        foreach (dynamic rule in rules)
        {
            string name = rule.Name;
            object request;
            if (name == null || !expected.TryGetValue(name, out request)) continue;
            if (existing.ContainsKey(name) || !Equivalent(rule, request, tunnel)) return 4;
            existing.Add(name, (object)rule);
        }
        foreach (var item in expected)
        {
            object match;
            if (!existing.TryGetValue(item.Key, out match)) rules.Add(item.Value);
            else if (!((dynamic)match).Enabled) ((dynamic)match).Enabled = true;
        }
        return 0;
    }
}
