$root = 'C:\Users\<user>\code\rust-loom'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public class W {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h,int x,int y,int w,int ht,bool r);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h,out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h,IntPtr dc,uint f);
  public struct RECT { public int L,T,R,B; }
}
'@
[void][W]::SetProcessDPIAware()
foreach ($a in 'writer','sheets','present','photo','encode','studio','motion','video') {
  $p = Start-Process "$root\loom-$a\target\debug\loom-$a.exe" -PassThru
  for ($i = 0; $i -lt 60 -and $p.MainWindowHandle -eq 0; $i++) { Start-Sleep -Milliseconds 500; $p.Refresh() }
  Start-Sleep 8
  [void][W]::MoveWindow($p.MainWindowHandle, 40, 40, 1440, 900, $true)
  Start-Sleep 5
  $rc = New-Object W+RECT
  [void][W]::GetWindowRect($p.MainWindowHandle, [ref]$rc)
  $bmp = New-Object Drawing.Bitmap ($rc.R - $rc.L), ($rc.B - $rc.T)
  $g = [Drawing.Graphics]::FromImage($bmp); $dc = $g.GetHdc()
  [void][W]::PrintWindow($p.MainWindowHandle, $dc, 2)
  $g.ReleaseHdc($dc); $g.Dispose()
  $bmp.Save("$root\target-spike-shots\$a-windows.png"); $bmp.Dispose()
  Stop-Process -Id $p.Id -Force
  "$a ok"
}
$out = New-Object Drawing.Bitmap 1440, 1800
$g = [Drawing.Graphics]::FromImage($out); $g.InterpolationMode = 'HighQualityBicubic'
$i = 0
foreach ($a in 'writer','sheets','present','photo','encode','studio','motion','video') {
  $img = [Drawing.Image]::FromFile("$root\target-spike-shots\$a-windows.png")
  $g.DrawImage($img, ($i % 2) * 720, [math]::Floor($i / 2) * 450, 720, 450); $img.Dispose(); $i++
}
$out.Save("$root\target-spike-shots\overview-windows.png")
