[CmdletBinding()]
param(
    [switch]$ListOnly,
    [switch]$ShowPaths
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$clientManifest = Join-Path $repoRoot 'crates/ksp_client/Cargo.toml'
$launcherManifest = Join-Path $repoRoot 'crates/ksp_launcher/Cargo.toml'
$assetsManifest = Join-Path $repoRoot 'crates/ksp_assets/Cargo.toml'

$targets = @(
    @{ Manifest = $clientManifest; Kind = 'test'; Name = 'tracking_station_audit'; Filter = 'tracking_station_audit::tests::original_tracking_station_has_deterministic_loader_inventory' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::debug_ksploading_canvas_drops' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::settings_cancel_hit_matches_expanded_controller_at_multiple_resolutions' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::original_rotato_fixed_step_and_hierarchy' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::stripped_bindings_recover_the_unique_animated_environment' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::serialized_starting_area_is_used_without_name_matching' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::dump_loading_screen_awake' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::loading_screen_awake_runs_through_interpreter' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::dump_tmp_onenable' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::dump_tmp_awake' },
    @{ Manifest = $clientManifest; Kind = 'test'; Name = 'tracking_station_runtime'; Filter = 'original_station_combines_scene_and_spawned_ui_with_local_camera_links' },
    @{ Manifest = $clientManifest; Kind = 'test'; Name = 'tracking_station_runtime'; Filter = 'original_tracking_station_runtime_exposes_render_assets_and_return_route' },
    @{ Manifest = $launcherManifest; Kind = 'test'; Name = 'original_scenes'; Filter = 'original_tracking_station_expands_the_serialized_knowledge_base_canvas' },
    @{ Manifest = $launcherManifest; Kind = 'test'; Name = 'original_scenes'; Filter = 'original_scenes_expand_from_cached_documents' },
    @{ Manifest = $assetsManifest; Kind = 'test'; Name = 'serialized_ui_invariants'; Filter = 'original_loading_scene_rect_transform_children_match_father_links' }
)

if ($ListOnly) {
    Write-Host 'Profile: external KSP probes (15 ignored external tests; research-only probes excluded).'
    foreach ($target in $targets) {
        $testName = if ($target.Filter.StartsWith("$($target.Name)::")) { $target.Filter } else { "$($target.Name)::$($target.Filter)" }
        Write-Host "  $testName"
    }
    exit 0
}

function Stop-WithError([string]$Message) {
    [Console]::Error.WriteLine("ERROR: $Message")
    exit 2
}

function Get-Sha256Text([string]$Text) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
        return [Convert]::ToHexString($sha.ComputeHash($bytes)).ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Get-FileSha256([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        return [Convert]::ToHexString($sha.ComputeHash($stream)).ToLowerInvariant()
    } finally {
        $sha.Dispose()
        $stream.Dispose()
    }
}

$kspDirValue = [Environment]::GetEnvironmentVariable('KSP_DIR')
if ([string]::IsNullOrWhiteSpace($kspDirValue)) {
    Stop-WithError 'KSP_DIR is required. Set it to the KSP export root directory containing Assets.'
}

$kspDir = [IO.Path]::GetFullPath($kspDirValue)
$assetsRoot = Join-Path $kspDir 'Assets'
$scenesRoot = Join-Path $assetsRoot '_Scenes'
$requiredScenes = @(
    'trackingStation.unity',
    'ksploading.unity',
    'kspMainMenu.unity',
    'pFlight4.unity',
    'editor.unity',
    'spaceCenter.unity',
    'kspsettings.unity',
    'kspcredits.unity'
)
if (-not (Test-Path -LiteralPath $kspDir -PathType Container)) {
    Stop-WithError 'KSP_DIR does not exist or is not a directory.'
}
if (-not (Test-Path -LiteralPath $assetsRoot -PathType Container)) {
    Stop-WithError 'KSP_DIR must contain an Assets directory.'
}
foreach ($sceneName in $requiredScenes) {
    if (-not (Test-Path -LiteralPath (Join-Path $scenesRoot $sceneName) -PathType Leaf)) {
        Stop-WithError "Required external probe scene is missing: $sceneName"
    }
}

$assemblyCandidates = @(
    (Join-Path $kspDir 'AuxiliaryFiles/GameAssemblies/Assembly-CSharp.dll'),
    (Join-Path $kspDir 'KSP_x64_Data/Managed/Assembly-CSharp.dll'),
    (Join-Path $kspDir 'Managed/Assembly-CSharp.dll')
)
$assemblyPath = $assemblyCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (-not $assemblyPath) {
    Stop-WithError 'Assembly-CSharp.dll is missing from supported export layouts under KSP_DIR.'
}

$optionalInputs = @(
    @{ Name = 'KSP_EDITOR_SCENE'; Kind = 'file'; Paired = 'KSP_EDITOR_ASSET_ROOT' },
    @{ Name = 'KSP_EDITOR_ASSET_ROOT'; Kind = 'directory'; Paired = 'KSP_EDITOR_SCENE' },
    @{ Name = 'KSP_SETTINGS_DATA'; Kind = 'file' },
    @{ Name = 'KSP_LOADING_DATA'; Kind = 'file' },
    @{ Name = 'KSP_MENU_DATA'; Kind = 'file' }
)
foreach ($input in $optionalInputs) {
    $value = [Environment]::GetEnvironmentVariable($input.Name)
    if ([string]::IsNullOrWhiteSpace($value)) { continue }
    $expectedType = if ($input.Kind -eq 'file') { 'Leaf' } else { 'Container' }
    if (-not (Test-Path -LiteralPath $value -PathType $expectedType)) {
        Stop-WithError "$($input.Name) points to a missing $($input.Kind)."
    }
    if ($input.ContainsKey('Paired')) {
        $pairValue = [Environment]::GetEnvironmentVariable($input.Paired)
        if ([string]::IsNullOrWhiteSpace($pairValue)) {
            Stop-WithError "$($input.Name) and $($input.Paired) must be set together."
        }
    }
}
$settingsData = [Environment]::GetEnvironmentVariable('KSP_SETTINGS_DATA')
if ([string]::IsNullOrWhiteSpace($settingsData)) {
    $settingsData = Join-Path ([IO.Path]::GetTempPath()) 'opencode/ksp_settings_recovery/settings.json'
}
if (-not (Test-Path -LiteralPath $settingsData -PathType Leaf)) {
    Stop-WithError 'Settings resolution probe requires KSP_SETTINGS_DATA or the default local Settings recovery file.'
}

$inputIdentityParts = foreach ($sceneName in ($requiredScenes | Sort-Object -CaseSensitive)) {
    "$sceneName=$(Get-FileSha256 (Join-Path $scenesRoot $sceneName))"
}
$assetTreeParts = Get-ChildItem -LiteralPath $assetsRoot -File -Recurse -Force | ForEach-Object {
    $relative = [IO.Path]::GetRelativePath($assetsRoot, $_.FullName).Replace('\\', '/')
    "$relative`0$(Get-FileSha256 $_.FullName)"
} | Sort-Object -CaseSensitive
$inputIdentityParts += "AssetsTree=$(Get-Sha256Text ($assetTreeParts -join "`n"))"
$inputIdentityParts += "Assembly-CSharp.dll=$(Get-FileSha256 $assemblyPath)"
$inputIdentityParts += "SettingsRecovery.json=$(Get-FileSha256 $settingsData)"
$inputIdentityParts += "KSP_SETTINGS_DATA=$(Get-FileSha256 $settingsData)"
foreach ($input in $optionalInputs) {
    $value = [Environment]::GetEnvironmentVariable($input.Name)
    if ([string]::IsNullOrWhiteSpace($value) -or $input.Name -eq 'KSP_SETTINGS_DATA') { continue }
    $resolvedInput = [IO.Path]::GetFullPath($value)
    if ($input.Kind -eq 'file') {
        $inputHash = Get-FileSha256 $resolvedInput
    } else {
        $inventory = Get-ChildItem -LiteralPath $resolvedInput -File -Recurse -Force | ForEach-Object {
            $relative = [IO.Path]::GetRelativePath($resolvedInput, $_.FullName).Replace('\', '/')
            "$relative`0$(Get-FileSha256 $_.FullName)"
        } | Sort-Object -CaseSensitive
        $inputHash = Get-Sha256Text ($inventory -join "`n")
    }
    $inputIdentityParts += "$($input.Name)=$inputHash"
}

$revision = (& git -C $repoRoot rev-parse HEAD 2>$null)
if ($LASTEXITCODE -ne 0) { Stop-WithError 'Could not read Git HEAD.' }
$revision = $revision.Trim()
$statusText = (& git -C $repoRoot status --porcelain=v1 --untracked-files=all 2>$null) -join "`n"
if ($LASTEXITCODE -ne 0) { Stop-WithError 'Could not read Git working-tree status.' }
$dirtyState = if ([string]::IsNullOrWhiteSpace($statusText)) { 'clean' } else { 'dirty' }
$diffText = (& git -C $repoRoot diff HEAD --binary 2>$null) -join "`n"
if ($LASTEXITCODE -ne 0) { Stop-WithError 'Could not compute Git tracked-diff identity.' }
$trackedDiffDigest = Get-Sha256Text $diffText
$untrackedPaths = @(& git -C $repoRoot ls-files --others --exclude-standard 2>$null)
if ($LASTEXITCODE -ne 0) { Stop-WithError 'Could not enumerate untracked Git files.' }
$untrackedParts = foreach ($relativePath in ($untrackedPaths | Sort-Object -CaseSensitive)) {
    $untrackedPath = Join-Path $repoRoot $relativePath
    if (Test-Path -LiteralPath $untrackedPath -PathType Leaf) {
        "$relativePath`0$(Get-FileSha256 $untrackedPath)"
    }
}
$untrackedDigest = Get-Sha256Text (($untrackedParts | Where-Object { $_ }) -join "`n")
$worktreeDigest = Get-Sha256Text("status`n$statusText`ntracked-diff`n$trackedDiffDigest`nuntracked-content`n$untrackedDigest")
$inputDigest = Get-Sha256Text (($inputIdentityParts | Sort-Object -CaseSensitive) -join "`n")

Write-Host 'Profile: external KSP probes (15 ignored external tests in ksp_client, ksp_launcher, and ksp_assets; research-only probes excluded).'
Write-Host 'Input identity includes sorted relative paths and SHA-256 content hashes for every file under KSP_DIR/Assets.'
Write-Host "Git HEAD: $revision"
Write-Host "Git working tree: $dirtyState"
Write-Host "Git tracked-diff digest (SHA-256): $trackedDiffDigest"
Write-Host "Git untracked-content digest (SHA-256): $untrackedDigest"
Write-Host "Git worktree identity digest (SHA-256): $worktreeDigest"
Write-Host "KSP input identity digest (SHA-256): $inputDigest"
if ($ShowPaths) {
    Write-Host "KSP_DIR: $kspDir"
    Write-Host "Assets root: $assetsRoot"
    Write-Host "Assembly-CSharp.dll: $assemblyPath"
    Write-Host "Settings recovery input: $settingsData"
    foreach ($input in $optionalInputs) {
        $value = [Environment]::GetEnvironmentVariable($input.Name)
        if (-not [string]::IsNullOrWhiteSpace($value)) {
            Write-Host "  $($input.Name): $([IO.Path]::GetFullPath($value))"
        }
    }
} else {
    Write-Host "External inputs: validated ($($requiredScenes.Count) named scene files, managed assembly, Settings recovery); paths redacted."
}

$uncovered = @(
    'ksp_client::tests::editor_scene_diagnostic::editor_scene_adapter_reports_original_scene_and_active_camera_contract (non-ignored silent return if neither configured scene pair nor KSP_DIR is available)',
    'ksp_client::tests::settings_asset_audit::settings_recovery_preserves_ownership_and_remaps_local_references (non-ignored silent return if KSP_DIR is unavailable; second return if no Settings recovery overlay exists)',
    'ksp_client::tests::credits_runtime::original_credits_scene_produces_serialized_text_draws_when_available (non-ignored silent return if KSP_DIR or original credits scene is unavailable)'
)
Write-Host 'Remaining non-ignored silent-return tests, not executed by this ignored-test profile:'
$uncovered | ForEach-Object { Write-Host "  $_" }

$targets = @(
    @{ Manifest = $clientManifest; Kind = 'test'; Name = 'tracking_station_audit'; Filter = 'tracking_station_audit::tests::original_tracking_station_has_deterministic_loader_inventory' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::debug_ksploading_canvas_drops' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::settings_cancel_hit_matches_expanded_controller_at_multiple_resolutions' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::original_rotato_fixed_step_and_hierarchy' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::stripped_bindings_recover_the_unique_animated_environment' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::serialized_starting_area_is_used_without_name_matching' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::dump_loading_screen_awake' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::loading_screen_awake_runs_through_interpreter' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::dump_tmp_onenable' },
    @{ Manifest = $clientManifest; Kind = 'bin'; Name = 'ksp_client'; Filter = 'tests::dump_tmp_awake' },
    @{ Manifest = $clientManifest; Kind = 'test'; Name = 'tracking_station_runtime'; Filter = 'original_station_combines_scene_and_spawned_ui_with_local_camera_links' },
    @{ Manifest = $clientManifest; Kind = 'test'; Name = 'tracking_station_runtime'; Filter = 'original_tracking_station_runtime_exposes_render_assets_and_return_route' },
    @{ Manifest = $launcherManifest; Kind = 'test'; Name = 'original_scenes'; Filter = 'original_tracking_station_expands_the_serialized_knowledge_base_canvas' },
    @{ Manifest = $launcherManifest; Kind = 'test'; Name = 'original_scenes'; Filter = 'original_scenes_expand_from_cached_documents' },
    @{ Manifest = $assetsManifest; Kind = 'test'; Name = 'serialized_ui_invariants'; Filter = 'original_loading_scene_rect_transform_children_match_father_links' }
)
if ($ListOnly) {
    $listedManifests = @{}
    foreach ($target in $targets) {
        if (-not $listedManifests.ContainsKey($target.Manifest)) {
            & cargo test --manifest-path $target.Manifest "--$($target.Kind)" $target.Name -- --list
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            $listedManifests[$target.Manifest] = $true
        }
    }
    exit 0
}
foreach ($target in $targets) {
    Write-Host "Running ignored external test: $($target.Name)::$($target.Filter)"
    & cargo test --manifest-path $target.Manifest "--$($target.Kind)" $target.Name $target.Filter -- --ignored --exact
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
