# Builds small programs that check-imports.ps1 has to refuse, and one it has to
# pass, for both processors.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\..\.."

$work = "$PWD\target\packaging\imports"
$null = New-Item -ItemType Directory -Force $work

# The call never happens, but the program has to import the function to be able to.
$hook = @'
#[link(name = "user32")]
unsafe extern "system" {
    fn HOOK(kind: i32, call: usize, module: usize, thread: u32) -> usize;
}
fn main() {
    if std::env::args().count() > 9 {
        unsafe { HOOK(0, 0, 0, 0) };
    }
}
'@
$cases = @(
    @{ name = 'plain'; source = 'fn main() {}'; static = $true; refusal = $null }
    @{ name = 'hook-w'; source = $hook.Replace('HOOK', 'SetWindowsHookExW'); static = $true; refusal = 'imports SetWindowsHookExW' }
    @{ name = 'hook-a'; source = $hook.Replace('HOOK', 'SetWindowsHookExA'); static = $true; refusal = 'imports SetWindowsHookExA' }
    # Without the C runtime linked in, a program needs vcruntime140.dll.
    @{ name = 'runtime'; source = 'fn main() { println!(); }'; static = $false; refusal = 'needs vcruntime140\.dll' }
)

foreach ($target in 'x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc') {
    foreach ($case in $cases) {
        $program = "$work\$($case.name)-$target.exe"
        Set-Content "$work\$($case.name).rs" $case.source
        $crt = if ($case.static) { '+crt-static' } else { '-crt-static' }
        rustc --edition 2024 --target $target -C "target-feature=$crt" -o $program "$work\$($case.name).rs"
        $said = $null
        try { & "$PSScriptRoot\check-imports.ps1" $program } catch { $said = "$_" }
        if ($case.refusal) {
            if ($said -notmatch $case.refusal) { throw "$($case.name) for $target was not refused: $said" }
        } elseif ($said) {
            throw "$($case.name) for $target was refused: $said"
        }
        "ok: $($case.name) for $target"
    }
}
