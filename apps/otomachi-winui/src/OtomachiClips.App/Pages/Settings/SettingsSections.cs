using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace OtomachiClips.App.Pages.Settings;

/// <summary>The tabs of the settings page: one panel on screen at a time, starting from the top.</summary>
internal sealed class SettingsSections(SelectorBar tabs, ScrollViewer scroller, params (SelectorBarItem Tab, Panel Panel)[] sections)
{
    public IEnumerable<Panel> Panels => sections.Select(s => s.Panel);

    public void ShowFirst() => tabs.SelectedItem = sections[0].Tab;

    public void Show()
    {
        foreach (var (tab, panel) in sections)
        {
            panel.Visibility = ReferenceEquals(tabs.SelectedItem, tab) ? Visibility.Visible : Visibility.Collapsed;
        }

        scroller.ChangeView(null, 0, null, disableAnimation: true);
    }
}
