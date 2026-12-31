#nullable enable
using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace System.Web.Script.Serialization
{
    /// <summary>
    /// High-performance .NET 8 System.Text.Json drop-in replacement for legacy System.Web.Script.Serialization.JavaScriptSerializer.
    /// Preserves exact untyped object semantics (Dictionary&lt;string, object&gt;, ArrayList, int/long/decimal/double, bool, string)
    /// while gaining native UTF-8 parsing speed and zero System.Web dependency.
    /// </summary>
    public sealed class JavaScriptSerializer
    {
        public int MaxJsonLength { get; set; } = 32 * 1024 * 1024;
        public int RecursionLimit { get; set; } = 100;

        private static readonly JsonSerializerOptions SharedOptions = CreateOptions();

        private static JsonSerializerOptions CreateOptions()
        {
            var opts = new JsonSerializerOptions
            {
                PropertyNameCaseInsensitive = true,
                IncludeFields = true,
                AllowTrailingCommas = true,
                ReadCommentHandling = JsonCommentHandling.Skip,
                NumberHandling = JsonNumberHandling.AllowReadingFromString,
                Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
                MaxDepth = 128
            };
            opts.Converters.Add(new LegacyObjectJsonConverter());
            opts.Converters.Add(new LegacyArrayListJsonConverter());
            return opts;
        }

        public string Serialize(object? obj)
        {
            if (obj == null) return "null";
            return JsonSerializer.Serialize(obj, obj.GetType(), SharedOptions);
        }

        public object? DeserializeObject(string input)
        {
            if (string.IsNullOrWhiteSpace(input)) return null;
            using var doc = JsonDocument.Parse(input, new JsonDocumentOptions
            {
                AllowTrailingCommas = true,
                CommentHandling = JsonCommentHandling.Skip,
                MaxDepth = Math.Max(64, RecursionLimit)
            });
            return MaterializeElement(doc.RootElement);
        }

        public T? Deserialize<T>(string input)
        {
            if (string.IsNullOrWhiteSpace(input)) return default;

            Type target = typeof(T);
            if (target == typeof(object))
                return (T?)DeserializeObject(input);

            if (target == typeof(Dictionary<string, object>))
            {
                object? obj = DeserializeObject(input);
                if (obj is Dictionary<string, object> dict) return (T)(object)dict;
                return default;
            }

            return JsonSerializer.Deserialize<T>(input, SharedOptions);
        }

        internal static object? MaterializeElement(JsonElement el)
        {
            switch (el.ValueKind)
            {
                case JsonValueKind.Object:
                {
                    var dict = new Dictionary<string, object?>();
                    foreach (JsonProperty prop in el.EnumerateObject())
                    {
                        dict[prop.Name] = MaterializeElement(prop.Value);
                    }
                    return dict;
                }
                case JsonValueKind.Array:
                {
                    var list = new ArrayList();
                    foreach (JsonElement item in el.EnumerateArray())
                    {
                        list.Add(MaterializeElement(item));
                    }
                    return list;
                }
                case JsonValueKind.String:
                    return el.GetString();
                case JsonValueKind.Number:
                    if (el.TryGetInt32(out int i32)) return i32;
                    if (el.TryGetInt64(out long i64)) return i64;
                    if (el.TryGetDecimal(out decimal dec)) return dec;
                    return el.GetDouble();
                case JsonValueKind.True:
                    return true;
                case JsonValueKind.False:
                    return false;
                case JsonValueKind.Null:
                case JsonValueKind.Undefined:
                default:
                    return null;
            }
        }

        private sealed class LegacyObjectJsonConverter : JsonConverter<object?>
        {
            public override object? Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)
            {
                using var doc = JsonDocument.ParseValue(ref reader);
                return MaterializeElement(doc.RootElement);
            }

            public override void Write(Utf8JsonWriter writer, object? value, JsonSerializerOptions options)
            {
                if (value == null)
                {
                    writer.WriteNullValue();
                    return;
                }
                Type runtimeType = value.GetType();
                if (runtimeType == typeof(object))
                {
                    writer.WriteStartObject();
                    writer.WriteEndObject();
                    return;
                }
                JsonSerializer.Serialize(writer, value, runtimeType, options);
            }
        }

        private sealed class LegacyArrayListJsonConverter : JsonConverter<ArrayList>
        {
            public override ArrayList Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)
            {
                using var doc = JsonDocument.ParseValue(ref reader);
                if (doc.RootElement.ValueKind != JsonValueKind.Array)
                    return new ArrayList();
                var list = new ArrayList();
                foreach (JsonElement item in doc.RootElement.EnumerateArray())
                    list.Add(MaterializeElement(item));
                return list;
            }

            public override void Write(Utf8JsonWriter writer, ArrayList value, JsonSerializerOptions options)
            {
                writer.WriteStartArray();
                foreach (object? item in value)
                {
                    if (item == null) writer.WriteNullValue();
                    else JsonSerializer.Serialize(writer, item, item.GetType(), options);
                }
                writer.WriteEndArray();
            }
        }
    }
}
