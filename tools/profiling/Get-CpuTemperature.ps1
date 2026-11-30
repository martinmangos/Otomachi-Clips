# Reads the CPU temperature of an ASUS PC through the ASUS system driver that is
# already installed (\\.\ATKACPI), for the thermal watch of the benchmarks
# (ADR-049). A test tool only: it is not part of the app.
#
# It can only read. The one request it sends is fixed in the code below: the
# "device status" read (DSTS) of the CPU temperature. It takes no parameter
# that could change the request, opens the driver with read access only, needs
# no administrator rights and installs nothing. ASUS does not document this
# interface; G-Helper reads the temperature the same way.
#
# Writes the temperature in Celsius, or nothing if it cannot be read.
param(
    # Keep reading for this many seconds, one line each time.
    [ValidateRange(0, 600)][int]$Watch = 0,
    [ValidateRange(2, 60)][int]$Every = 2
)
$ErrorActionPreference = 'Stop'

if (-not ('OtomachiBench.AsusCpuTemperature' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace OtomachiBench {
    public static class AsusCpuTemperature {
        const uint GenericRead = 0x80000000;
        const uint ShareReadWrite = 3;
        const uint OpenExisting = 3;
        // CTL_CODE with FILE_ANY_ACCESS: read access is enough.
        const uint Control = 0x0022240C;
        // "DSTS": read a device's status. The only method this class sends.
        const uint ReadStatus = 0x53545344;
        const uint CpuTemperature = 0x00120094;
        // Set in the answer when the device exists.
        const int Present = 0x10000;

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern SafeFileHandle CreateFileW(string name, uint access, uint share,
            IntPtr security, uint creation, uint flags, IntPtr template);

        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool DeviceIoControl(SafeFileHandle device, uint code, byte[] input,
            int inputSize, byte[] output, int outputSize, out int returned, IntPtr overlapped);

        // Degrees Celsius. Throws with the reason when there is no valid value.
        public static int Read() {
            using (var device = CreateFileW(@"\\.\ATKACPI", GenericRead, ShareReadWrite,
                       IntPtr.Zero, OpenExisting, 0, IntPtr.Zero)) {
                if (device.IsInvalid)
                    throw new InvalidOperationException(
                        "cannot open the ASUS driver, error " + Marshal.GetLastWin32Error());
                // Method, argument length, device id, zero.
                var input = new byte[16];
                BitConverter.GetBytes(ReadStatus).CopyTo(input, 0);
                BitConverter.GetBytes(8u).CopyTo(input, 4);
                BitConverter.GetBytes(CpuTemperature).CopyTo(input, 8);
                var output = new byte[16];
                int returned;
                if (!DeviceIoControl(device, Control, input, input.Length, output,
                        output.Length, out returned, IntPtr.Zero))
                    throw new InvalidOperationException(
                        "the read failed, error " + Marshal.GetLastWin32Error());
                int answer = BitConverter.ToInt32(output, 0);
                int celsius = answer - Present;
                // Outside this range it is not a temperature of a running CPU.
                if (returned < 4 || celsius < 1 || celsius > 125)
                    throw new InvalidOperationException(
                        "no temperature in the answer: 0x" + answer.ToString("X8"));
                return celsius;
            }
        }
    }
}
'@
}

$end = (Get-Date).AddSeconds($Watch)
do {
    try {
        $celsius = [OtomachiBench.AsusCpuTemperature]::Read()
        if ($Watch) { "$(Get-Date -Format HH:mm:ss)  CPU $celsius C" } else { $celsius }
    } catch {
        Write-Warning $_.Exception.InnerException.Message
        break
    }
    if ($Watch) { Start-Sleep -Seconds $Every }
} while ((Get-Date) -lt $end)
