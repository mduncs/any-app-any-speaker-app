using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Reflection;
using System.Threading.Tasks;
using System.Windows.Forms;

[assembly: AssemblyTitle("Any App, Any Speaker Setup")]
[assembly: AssemblyProduct("Any App, Any Speaker")]

class Setup : Form
{
    [STAThread]
    static int Main(string[] args)
    {
        try
        {
            if (args.Length == 1 && args[0] == "--verify") { Package.Verify(); return 0; }
            if (args.Length == 2) return Firewall.Apply(args[0], args[1]);
            if (args.Length != 0) return 1;
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            if (Firewall.Elevated())
            {
                MessageBox.Show("Double-click Setup normally, not as administrator. Only firewall changes need approval.", Package.Product);
                return 1;
            }
            Application.Run(new Setup());
            return 0;
        }
        catch
        {
            if (args.Length == 0) MessageBox.Show("Setup couldn't start. Get a fresh copy and try again.", Package.Product);
            return 1;
        }
    }

    readonly Label heading = new Label();
    readonly Label detail = new Label();
    readonly Label status = new Label();
    readonly CheckBox login = new CheckBox();
    readonly Button primary = new Button();
    readonly Button close = new Button();
    readonly Button nearby = new Button();
    readonly Button remote = new Button();
    readonly ProgressBar progress = new ProgressBar();
    bool installed, busy, waitingForTunnel;

    void Place(Control item, string text, int x, int y, int width, int height)
    {
        item.Text = text;
        item.SetBounds(x, y, width, height);
        Controls.Add(item);
    }

    Setup() : this(Directory.Exists(Package.Destination),
        File.Exists(Package.ShortcutPath(Environment.SpecialFolder.Startup))) {}

    Setup(bool repair, bool startup)
    {
        Text = Package.Product + " Setup";
        Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        Font = new Font("Segoe UI", 10);
        FormBorderStyle = FormBorderStyle.FixedDialog;
        MaximizeBox = false;
        StartPosition = FormStartPosition.CenterScreen;
        AutoScaleDimensions = new SizeF(96, 96);
        AutoScaleMode = AutoScaleMode.Dpi;
        ClientSize = new Size(556, 354);
        BackColor = SystemColors.Window;
        ForeColor = SystemColors.WindowText;

        heading.Font = new Font(Font.FontFamily, 16, FontStyle.Bold);
        Place(heading, Package.Product, 24, 18, 508, 42);
        Place(detail, "Play an app's sound on another computer. Connect over Wi-Fi or an Ethernet cable without an account, or use Tailscale on different networks.\n\n" +
            (repair ? "Quit the tray app before updating. Your pairings and settings stay in place."
                    : "Install just for you. Find the app in Start. It won't open until you choose Open setup."),
            26, 66, 504, 114);
        Place(login, startup ? "Keep existing login shortcut" : "Start at login", 26, 178, 500, 32);
        login.Checked = startup;
        login.Enabled = !startup;

        Place(nearby, "Allow Nearby", 26, 162, 155, 38);
        Place(remote, "Allow Tailscale", 195, 162, 155, 38);
        nearby.Visible = remote.Visible = false;
        nearby.Click += delegate { Allow(nearby, Firewall.Nearby); };
        remote.Click += delegate { Allow(remote, Firewall.Remote); };

        Place(progress, "", 26, 217, 504, 5);
        progress.Style = ProgressBarStyle.Marquee;
        progress.Visible = false;
        Place(status, "After installation, choose which connections to allow through Windows Firewall. You can skip that step.", 26, 232, 504, 54);
        Place(primary, repair ? "Repair or update" : "Install", 264, 298, 152, 36);
        Place(close, "Cancel", 426, 298, 104, 36);
        primary.Click += delegate { if (installed) Launch(); else Install(); };
        close.Click += delegate { Close(); };
        FormClosing += delegate(object sender, FormClosingEventArgs e) { if (busy) e.Cancel = true; };
        AcceptButton = primary;
        CancelButton = close;
    }

    void Working(bool active, string message)
    {
        busy = progress.Visible = UseWaitCursor = active;
        primary.Enabled = close.Enabled = !active;
        login.Enabled = !active && !File.Exists(Package.ShortcutPath(Environment.SpecialFolder.Startup));
        nearby.Enabled = remote.Enabled = !active;
        status.Text = message;
    }

    void Warn(string message)
    {
        MessageBox.Show(this, message, Text, MessageBoxButtons.OK, MessageBoxIcon.Information);
    }

    async void Install()
    {
        bool addLogin = login.Enabled && login.Checked;
        Working(true, "Checking and installing the app...");
        try
        {
            await Task.Run((Action)Package.Install);
        }
        catch (InvalidDataException) { Working(false, "The installer is damaged. Get a fresh copy and try again."); return; }
        catch (InvalidOperationException ex) { Working(false, ex.Message); return; }
        catch
        {
            Working(false, "Quit the app in the notification area, check free disk space and access to Local AppData, then try again.");
            return;
        }

        ConnectionOptions();
        try { Package.Shortcut(Environment.SpecialFolder.Programs, "--setup"); }
        catch { Warn("Installed, but Windows couldn't add the app to Start. Use Open setup here instead."); }
        if (addLogin)
        {
            try { Package.Shortcut(Environment.SpecialFolder.Startup, ""); }
            catch { Warn("Start at login wasn't changed. You can turn it on later in Settings."); }
        }
    }

    void ConnectionOptions()
    {
        installed = true;
        login.Visible = false;
        heading.Text = "Choose your connection";
        detail.Text = "Use Nearby for private Wi-Fi or a direct cable. For different networks, sign in to Tailscale on both computers.\n\nBoth buttons ask for administrator approval. You can skip them.";
        primary.Text = "Open setup";
        close.Text = "Done";
        nearby.Visible = remote.Visible = true;
        Working(false, "Installed. Open setup to start the app and add a computer. Run this installer again anytime to repair connections.");
    }

    async void Allow(Button button, string action)
    {
        Working(true, "Waiting for Windows Firewall...");
        int result;
        try { result = await Task.Run(() => Firewall.Request(action)); }
        catch (Win32Exception e) { result = e.NativeErrorCode == 1223 ? 5 : 1; }
        catch { result = 1; }
        if (action == Firewall.Remote) waitingForTunnel = result == 2;
        if (result == 0)
        {
            button.Text = action == Firewall.Nearby ? "Nearby allowed" : "Tailscale allowed";
            Working(false, action == Firewall.Nearby
                ? "Open setup and start Nearby on both computers. For a manually addressed cable, set only that trusted Ethernet connection to Private."
                : "Open the app on both computers, signed in to the same Tailscale account.");
            return;
        }
        switch (result)
        {
            case 2: Working(false, "Open setup for the Tailscale download. Once signed in, return here and choose Allow Tailscale."); break;
            case 3: Working(false, "Windows couldn't verify your installed app. Run Setup again to repair it."); break;
            case 4: Working(false, "Another firewall rule has the same name. Ask your administrator to review the app's rules."); break;
            case 5: Working(false, "Approval cancelled. You can try again or open the app without changing the firewall."); break;
            default: Working(false, "Windows couldn't finish adding the rules. Try again or ask your administrator to check Windows Firewall."); break;
        }
    }

    void Launch()
    {
        try
        {
            if (!Package.Current(Package.Destination)) throw new InvalidDataException();
            Process.Start(new ProcessStartInfo(Path.Combine(Package.Destination, Package.Tray), "--setup") {
                WorkingDirectory = Package.Destination, UseShellExecute = false
            });
            if (!waitingForTunnel) Close();
        }
        catch (InvalidOperationException) { Warn("If the app is already running, open Settings from its notification icon. Otherwise run the installer again to repair it."); }
        catch { Warn("Windows couldn't open the app. Run this installer again to repair it."); }
    }
}
