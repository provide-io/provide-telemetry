# Reaching Other Backends Through the Collector

provide-telemetry sends OTLP and serves Prometheus. A backend that speaks
neither needs something in between to translate: the
[OpenTelemetry Collector](https://opentelemetry.io/docs/collector/), sometimes
with a second agent behind it. The application does not change; it sends OTLP
either way.

| Backend | Route | Signals |
|---|---|---|
| Prometheus | Direct: OTLP push or a scrape. See [configuration.md](configuration.md) | metrics |
| InfluxDB | Collector, `influxdb` exporter | metrics, traces, logs |
| Graphite / Carbon | Collector, then Telegraf. The Collector has no Graphite exporter | metrics |

Both configurations below were run on 2026-12-26 with Collector contrib
0.167.0 and Telegraf 1.41.0. The Python SDK sent the data, and a stub that
recorded each write stood in for the database. They need the **contrib**
distribution (`otelcol-contrib`): the core one has no `influxdb` exporter.

## In the application

```bash
export OTEL_EXPORTER_OTLP_ENDPOINT=http://collector:4318
```

The SDKs send OTLP over HTTP by default, which is port 4318.
`PROVIDE_METRICS_PROMETHEUS_TRANSLATION` does not affect this route: a metric
arrives under the name the code gave it.

## InfluxDB

```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318

exporters:
  influxdb:
    endpoint: http://influxdb:8086
    org: my-org
    bucket: my-bucket
    token: ${env:INFLUX_TOKEN}

service:
  pipelines:
    metrics:
      receivers: [otlp]
      exporters: [influxdb]
    traces:
      receivers: [otlp]
      exporters: [influxdb]
    logs:
      receivers: [otlp]
      exporters: [influxdb]
```

The exporter writes line protocol to `/api/v2/write`. For a server that only
has the 1.x API, see `v1_compatibility` in the
[exporter's README](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/exporter/influxdbexporter).
The project rates the exporter beta for all three signals.

What to expect in the bucket:

- Each metric is its own measurement: a counter's value is in the field
  `counter`, a gauge's in `gauge`, and a histogram has one field per bucket
  bound plus `count`, `sum`, `min` and `max`. Spans go to `spans` and log
  records to `logs`.
- Metric attributes become tags, and so do resource attributes, including
  `service.instance.id` where the SDK sets it (Python does). That one is new for
  every process, so each restart starts new series. Drop it with the Collector's
  `resource` processor if you do not need it.

## Graphite

The contrib Collector can receive Carbon data (`carbon` receiver) but not send
it. Telegraf can, and it accepts OTLP, so the Collector forwards metrics to it:

```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318

exporters:
  otlp_grpc/telegraf:
    endpoint: telegraf:4317
    tls:
      insecure: true    # plaintext; only on a network you trust

service:
  pipelines:
    metrics:
      receivers: [otlp]
      exporters: [otlp_grpc/telegraf]
```

```toml
# telegraf.conf
[agent]
  omit_hostname = true

[[inputs.opentelemetry]]
  service_address = "grpc://0.0.0.0:4317"

[[outputs.graphite]]
  servers = ["graphite:2003"]
  graphite_tag_support = true
```

A counter `jobs` with the attribute `vm=a` arrives as
`jobs.counter;service.name=my-app;vm=a;… 2 <timestamp>`.

- `graphite_tag_support` needs Graphite 1.1 or newer. Without it, Telegraf
  builds a dotted path from its `template` setting, and the attributes have to
  be placed in that template.
- Each histogram bucket is a separate Graphite series, and counters and
  histograms also produce a `start_time_unix_nano` series that has no use
  there. Remove it with `fieldexclude = ["start_time_unix_nano"]` on the output.
- Only metrics take this route. Graphite does not store traces or logs.
