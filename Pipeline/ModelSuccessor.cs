using System.Text.RegularExpressions;

namespace AiProxy.Pipeline;

/// <summary>
/// Finds the model that takes over from a retired one: the newest model of the same <i>line</i>.
///
/// <para>
/// A line is a model id with its version taken out, so <c>claude-opus-5</c> and
/// <c>claude-opus-5.6</c> share the line <c>claude-opus</c>, and <c>gpt-5.6-luna</c> and
/// <c>gpt-6-luna</c> share <c>gpt-luna</c>. This needs no per-vendor rules. Everything that is not
/// a version stays part of the line (<c>mini</c>, <c>fast</c>, <c>70b</c>, <c>:free</c>), so a
/// model is never swapped for one of a different size, speed or price class.
/// </para>
/// </summary>
public static partial class ModelSuccessor
{
    private static readonly char[] Separators = ['-', '_', ':', '/', ' '];

    private static readonly HashSet<string> PreviewWords =
        new(StringComparer.OrdinalIgnoreCase) { "preview", "exp", "experimental", "beta" };

    /// <summary>
    /// The best replacement for <paramref name="retired"/> among <paramref name="available"/>, or
    /// null when its line has ended. Newer versions win over older ones, a stable release over a
    /// preview, and then the highest version is taken: the newest model has the longest life left.
    /// </summary>
    public static string? Find(string retired, IEnumerable<string> available)
    {
        var old = Parse(retired);
        if (old.Line.Length == 0)
        {
            return null;
        }

        return available
            .Where(id => !string.Equals(id, retired, StringComparison.OrdinalIgnoreCase))
            .Select(id => (Id: id, Model: Parse(id)))
            .Where(c => string.Equals(c.Model.Line, old.Line, StringComparison.OrdinalIgnoreCase))
            .OrderBy(c => CompareVersions(c.Model.Version, old.Version) < 0)
            .ThenBy(c => c.Model.IsPreview)
            .ThenByDescending(c => c.Model.Version, Comparer<IReadOnlyList<long>>.Create(CompareVersions))
            // An id without a date is the rolling name for the latest snapshot.
            .ThenByDescending(c => c.Model.Snapshot ?? long.MaxValue)
            .ThenBy(c => c.Id, StringComparer.Ordinal)
            .Select(c => c.Id)
            .FirstOrDefault();
    }

    private readonly record struct ParsedModel(
        string Line, IReadOnlyList<long> Version, long? Snapshot, bool IsPreview);

    private static ParsedModel Parse(string model)
    {
        var line = new List<string>();
        var version = new List<long>();
        var snapshot = "";
        var isPreview = false;

        foreach (var segment in model.Split(Separators, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            if (PreviewWords.Contains(segment))
            {
                isPreview = true;
                continue;
            }

            var match = VersionedSegment().Match(segment);
            if (!match.Success)
            {
                line.Add(segment);
                continue;
            }

            var name = match.Groups["name"].Value;
            var number = match.Groups["number"].Value;

            // "o3" and "llama3.1" carry their version in the name; a bare "v2" is only a version.
            if (name.Length > 0 && !name.Equals("v", StringComparison.OrdinalIgnoreCase))
            {
                line.Add(name);
            }

            // Four or more digits are a date ("20241022", "0613"), which also claims the numbers
            // after it ("2024-08-06"); so do numbers after "preview" ("preview-05-06").
            var isDate = !number.Contains('.') && (number.Length >= 4 || snapshot.Length > 0 || isPreview);
            if (isDate)
            {
                snapshot += number;
                continue;
            }

            version.AddRange(number.Split('.').Select(part => long.TryParse(part, out var n) ? n : 0));
        }

        return new ParsedModel(
            string.Join('-', line),
            version,
            long.TryParse(snapshot, out var date) ? date : null,
            isPreview);
    }

    private static int CompareVersions(IReadOnlyList<long> a, IReadOnlyList<long> b)
    {
        for (var i = 0; i < Math.Max(a.Count, b.Count); i++)
        {
            var result = (i < a.Count ? a[i] : 0).CompareTo(i < b.Count ? b[i] : 0);
            if (result != 0)
            {
                return result;
            }
        }

        return 0;
    }

    [GeneratedRegex(@"^(?<name>[a-z]*)(?<number>\d+(\.\d+)*)$", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex VersionedSegment();
}
