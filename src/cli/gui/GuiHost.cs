using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;

internal static class GuiHost
{
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int MessageBox(IntPtr parent, string message, string title, uint options);

    [STAThread]
    private static int Main()
    {
        try
        {
            var executable = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "alphacode.exe");
            if (!File.Exists(executable))
                throw new FileNotFoundException("Reinstall AlphaCode to restore alphacode.exe.", executable);

            var start = new ProcessStartInfo
            {
                FileName = executable,
                Arguments = "--gui",
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardError = true,
            };
            using (var child = Process.Start(start))
            {
                if (child == null)
                    throw new InvalidOperationException("Could not start alphacode.exe.");
                var details = child.StandardError.ReadToEnd();
                child.WaitForExit();
                if (child.ExitCode != 0)
                    throw new InvalidOperationException(string.IsNullOrWhiteSpace(details)
                        ? "The desktop app exited while starting."
                        : details.Trim());
            }
            return 0;
        }
        catch (Exception error)
        {
            MessageBox(IntPtr.Zero, error.Message, "Could not open AlphaCode Desktop", 0x10);
            return 1;
        }
    }
}
