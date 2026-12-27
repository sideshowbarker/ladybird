# Prints a window's UI Automation tree: type, name, class, framework, and patterns of each element.
param([long] $Window)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
$script:count = 0
function Show($element, $depth) {
    if ($depth -gt 18 -or $script:count -ge 300) { return }
    $script:count++
    $current = $element.Current
    $type = $current.ControlType.ProgrammaticName -replace '^ControlType\.', ''
    $patterns = ($element.GetSupportedPatterns() | ForEach-Object { $_.ProgrammaticName -replace 'PatternIdentifiers\.Pattern$', '' }) -join ','
    "{0}{1} '{2}' class={3} framework={4} patterns={5}" -f ('  ' * $depth), $type, $current.Name, $current.ClassName, $current.FrameworkId, $patterns
    $child = $walker.GetFirstChild($element)
    while ($child) {
        Show $child ($depth + 1)
        $child = $walker.GetNextSibling($child)
    }
}
Show ([System.Windows.Automation.AutomationElement]::FromHandle([IntPtr] $Window)) 0
"$script:count elements"
