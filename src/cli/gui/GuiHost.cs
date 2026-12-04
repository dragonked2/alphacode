using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

internal static class GuiHost
{
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int MessageBox(IntPtr parent, string message, string title, uint options);

    private static string ReadErrorTail(StreamReader stream)
    {
        const int maxCharacters = 16384;
        var tail = new StringBuilder(maxCharacters);
        var buffer = new char[4096];
        int read;
        while ((read = stream.Read(buffer, 0, buffer.Length)) > 0)
        {
            tail.Append(buffer, 0, read);
            if (tail.Length > maxCharacters)
                tail.Remove(0, tail.Length - maxCharacters);
        }
        if (tail.Length > 0 && char.IsLowSurrogate(tail[0]))
            tail.Remove(0, 1);
        return tail.ToString();
    }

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
                // Drain stderr continuously without retaining a desktop
                // session's entire lifetime of logs in the launcher process.
                var details = ReadErrorTail(child.StandardError);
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
