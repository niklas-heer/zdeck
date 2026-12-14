//! Built-in specs for infrastructure, container, database, and crypto tools:
//! `helm`, `podman`, `terraform`, `psql`, `sqlite3`, `openssl`, and `gpg`.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `helm` (Kubernetes package manager).
pub static HELM: CommandSpec = CommandSpec::new("helm", "Kubernetes package manager")
    .args("<command> [<args>]")
    .flags(&[
        FlagSpec::both("-n", "--namespace", "Kubernetes namespace for this request")
            .arg("<namespace>"),
        FlagSpec::long("--kube-context", "Kubeconfig context to use").arg("<context>"),
        FlagSpec::long("--kubeconfig", "Path to the kubeconfig file").arg("<path>"),
        FlagSpec::long("--debug", "Enable verbose output"),
    ])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("install", "Install a chart as a new release")
            .args("<release> <chart>")
            .flags(&[
                FlagSpec::both("-f", "--values", "Specify values in a YAML file")
                    .arg("<file>")
                    .repeatable(),
                FlagSpec::long("--set", "Set values on the command line (k=v)")
                    .arg("<k=v>")
                    .repeatable(),
                FlagSpec::long("--set-string", "Set string values on the command line")
                    .arg("<k=v>")
                    .repeatable(),
                FlagSpec::long(
                    "--create-namespace",
                    "Create the release namespace if missing",
                ),
                FlagSpec::long("--version", "Chart version constraint").arg("<ver>"),
                FlagSpec::long("--wait", "Wait until resources are ready"),
                FlagSpec::long(
                    "--atomic",
                    "Delete installation on failure (implies --wait)",
                ),
                FlagSpec::long("--timeout", "Time to wait for Kubernetes operations")
                    .arg("<duration>"),
                FlagSpec::long("--dry-run", "Simulate an install (client|server)"),
                FlagSpec::both("-o", "--output", "Output format (table|json|yaml)").arg("<format>"),
            ])
            .examples(&[
                "helm install my-app ./chart -n prod --create-namespace",
                "helm install redis oci://registry-1.docker.io/bitnamicharts/redis -f values.yaml",
            ]),
        CommandSpec::new(
            "upgrade",
            "Upgrade an existing release (or install with --install)",
        )
        .args("<release> <chart>")
        .flags(&[
            FlagSpec::both(
                "-i",
                "--install",
                "Install the release if it does not exist",
            ),
            FlagSpec::both("-f", "--values", "Specify values in a YAML file")
                .arg("<file>")
                .repeatable(),
            FlagSpec::long("--set", "Set values on the command line (k=v)")
                .arg("<k=v>")
                .repeatable(),
            FlagSpec::long("--reuse-values", "Reuse the last release's values"),
            FlagSpec::long("--reset-values", "Reset values to the chart defaults"),
            FlagSpec::long(
                "--create-namespace",
                "Create the release namespace if missing",
            ),
            FlagSpec::long("--version", "Chart version constraint").arg("<ver>"),
            FlagSpec::long("--wait", "Wait until upgraded resources are ready"),
            FlagSpec::long("--atomic", "Roll back changes if upgrade fails"),
            FlagSpec::long("--timeout", "Time to wait for Kubernetes operations").arg("<duration>"),
            FlagSpec::long("--dry-run", "Simulate an upgrade (client|server)"),
            FlagSpec::long("--force", "Force resource updates through replacement"),
        ])
        .examples(&[
            "helm upgrade --install my-app ./chart -f values.prod.yaml --atomic",
            "helm upgrade my-app ./chart --reuse-values --set image.tag=1.2.3",
        ]),
        CommandSpec::new("uninstall", "Uninstall a release")
            .aliases(&["del", "delete", "un"])
            .args("<release>...")
            .flags(&[
                FlagSpec::long("--keep-history", "Keep release history after uninstall"),
                FlagSpec::long("--dry-run", "Simulate an uninstall"),
                FlagSpec::long("--wait", "Wait until all resources are deleted"),
            ])
            .examples(&["helm uninstall my-app -n staging"]),
        CommandSpec::new("list", "List releases")
            .aliases(&["ls"])
            .flags(&[
                FlagSpec::both(
                    "-A",
                    "--all-namespaces",
                    "List releases across all namespaces",
                ),
                FlagSpec::both("-a", "--all", "Show all releases without status filtering"),
                FlagSpec::long("--failed", "Show failed releases"),
                FlagSpec::long("--pending", "Show pending releases"),
                FlagSpec::both("-f", "--filter", "Filter release names with a regex")
                    .arg("<regex>"),
                FlagSpec::both("-o", "--output", "Output format (table|json|yaml)").arg("<format>"),
            ])
            .examples(&["helm list -A", "helm list -n prod -o json"]),
        CommandSpec::new("status", "Display the status of a release")
            .args("<release>")
            .flags(&[
                FlagSpec::long("--revision", "Inspect a specific release revision").arg("<n>"),
                FlagSpec::both("-o", "--output", "Output format (table|json|yaml)").arg("<format>"),
            ])
            .examples(&["helm status my-app -n prod"]),
        CommandSpec::new("history", "Fetch release history")
            .aliases(&["hist"])
            .args("<release>")
            .flags(&[
                FlagSpec::long("--max", "Maximum number of revisions to include").arg("<n>"),
                FlagSpec::both("-o", "--output", "Output format (table|json|yaml)").arg("<format>"),
            ])
            .examples(&["helm history my-app -n prod"]),
        CommandSpec::new("rollback", "Roll back a release to a previous revision")
            .args("<release> [<revision>]")
            .flags(&[
                FlagSpec::long("--wait", "Wait until rolled-back resources are ready"),
                FlagSpec::long("--dry-run", "Simulate a rollback"),
                FlagSpec::long("--force", "Force resource updates through replacement"),
            ])
            .examples(&["helm rollback my-app 1 -n prod --wait"]),
        CommandSpec::new(
            "template",
            "Render chart templates locally without installing",
        )
        .args("<release> <chart>")
        .flags(&[
            FlagSpec::both("-f", "--values", "Specify values in a YAML file")
                .arg("<file>")
                .repeatable(),
            FlagSpec::long("--set", "Set values on the command line (k=v)")
                .arg("<k=v>")
                .repeatable(),
            FlagSpec::both("-s", "--show-only", "Only render specific template files")
                .arg("<template>")
                .repeatable(),
            FlagSpec::long("--include-crds", "Include CRDs in rendered output"),
            FlagSpec::long("--output-dir", "Write rendered templates to <dir>").arg("<dir>"),
        ])
        .examples(&[
            "helm template my-app ./chart -f values.yaml",
            "helm template my-app ./chart -s templates/deployment.yaml",
        ]),
        CommandSpec::new("lint", "Examine a chart for possible issues")
            .args("[<path>...]")
            .flags(&[
                FlagSpec::both("-f", "--values", "Specify values in a YAML file")
                    .arg("<file>")
                    .repeatable(),
                FlagSpec::long("--strict", "Fail on lint warnings"),
            ])
            .examples(&["helm lint ./chart --strict"]),
        CommandSpec::new("repo", "Add, list, remove, and update chart repositories")
            .args("<add | list | remove | update>")
            .subcommands(&[
                CommandSpec::new("add", "Add a chart repository")
                    .args("<name> <url>")
                    .flags(&[FlagSpec::long(
                        "--force-update",
                        "Replace the repo if it already exists",
                    )])
                    .examples(&["helm repo add bitnami https://charts.bitnami.com/bitnami"]),
                CommandSpec::new("list", "List chart repositories")
                    .aliases(&["ls"])
                    .examples(&["helm repo list"]),
                CommandSpec::new("update", "Update local chart repository caches")
                    .aliases(&["up"])
                    .examples(&["helm repo update"]),
                CommandSpec::new("remove", "Remove one or more chart repositories")
                    .aliases(&["rm"])
                    .args("<name>...")
                    .examples(&["helm repo remove bitnami"]),
            ])
            .examples(&["helm repo update", "helm repo list"]),
        CommandSpec::new("search", "Search for a keyword in charts")
            .args("<repo | hub> <keyword>")
            .subcommands(&[
                CommandSpec::new("repo", "Search local repositories for a keyword")
                    .args("<keyword>")
                    .flags(&[FlagSpec::both(
                        "-l",
                        "--versions",
                        "Show all chart versions",
                    )])
                    .examples(&["helm search repo postgres"]),
                CommandSpec::new("hub", "Search Artifact Hub for charts")
                    .args("<keyword>")
                    .examples(&["helm search hub ingress"]),
            ])
            .examples(&["helm search repo postgres"]),
        CommandSpec::new("show", "Show information about a chart")
            .args("<all | chart | crds | readme | values> <chart>")
            .subcommands(&[
                CommandSpec::new("values", "Show the chart's default values.yaml")
                    .args("<chart>")
                    .examples(&["helm show values bitnami/postgresql"]),
                CommandSpec::new("chart", "Show the chart's Chart.yaml")
                    .args("<chart>")
                    .examples(&["helm show chart ./chart"]),
                CommandSpec::new("readme", "Show the chart's README")
                    .args("<chart>")
                    .examples(&["helm show readme bitnami/postgresql"]),
            ])
            .examples(&["helm show values bitnami/postgresql"]),
        CommandSpec::new("get", "Download extended information about a release")
            .args("<all | manifest | values | notes | hooks> <release>")
            .subcommands(&[
                CommandSpec::new("values", "Download the values file for a release")
                    .args("<release>")
                    .flags(&[FlagSpec::both("-a", "--all", "Dump all computed values")])
                    .examples(&["helm get values my-app -n prod"]),
                CommandSpec::new("manifest", "Download the rendered manifest for a release")
                    .args("<release>")
                    .examples(&["helm get manifest my-app -n prod"]),
            ])
            .examples(&["helm get values my-app -n prod"]),
        CommandSpec::new("dependency", "Manage a chart's dependencies")
            .aliases(&["dep"])
            .args("<build | list | update> <chart>")
            .subcommands(&[
                CommandSpec::new("update", "Update charts/ based on Chart.yaml")
                    .args("<chart>")
                    .examples(&["helm dependency update ./chart"]),
                CommandSpec::new("build", "Rebuild charts/ from Chart.lock")
                    .args("<chart>")
                    .examples(&["helm dependency build ./chart"]),
                CommandSpec::new("list", "List dependencies for the given chart")
                    .args("<chart>")
                    .examples(&["helm dependency list ./chart"]),
            ])
            .examples(&["helm dependency update ./chart"]),
        CommandSpec::new("pull", "Download a chart from a repository")
            .aliases(&["fetch"])
            .args("<chart>")
            .flags(&[
                FlagSpec::long("--untar", "Untar the chart after downloading"),
                FlagSpec::both("-d", "--destination", "Directory to save chart to").arg("<dir>"),
                FlagSpec::long("--version", "Chart version constraint").arg("<ver>"),
            ])
            .examples(&["helm pull bitnami/nginx --untar"]),
        CommandSpec::new("version", "Print Helm client version information")
            .examples(&["helm version"]),
    ])
    .examples(&[
        "helm list -A",
        "helm upgrade --install my-app ./chart -f values.yaml",
    ]);

/// `podman` (daemonless container engine).
pub static PODMAN: CommandSpec =
    CommandSpec::new("podman", "Manage pods, containers, and OCI images")
        .args("<command> [<args>]")
        .flags(&[
            FlagSpec::both("-c", "--connection", "Connection to use for remote Podman")
                .arg("<name>"),
            FlagSpec::both("-r", "--remote", "Access remote Podman service"),
            FlagSpec::long("--log-level", "Log level (debug|info|warn|error)").arg("<level>"),
        ])
        .subcommands(&[
            CommandSpec::new("run", "Run a command in a new container")
                .args("<image> [<command> [<args>...]]")
                .flags(&[
                    FlagSpec::both("-d", "--detach", "Run container in background"),
                    FlagSpec::both("-i", "--interactive", "Keep STDIN open"),
                    FlagSpec::both("-t", "--tty", "Allocate a pseudo-TTY"),
                    FlagSpec::long("--rm", "Remove container when it exits"),
                    FlagSpec::both("-p", "--publish", "Publish container port to host")
                        .arg("<host:container>")
                        .repeatable(),
                    FlagSpec::both("-v", "--volume", "Bind mount a volume")
                        .arg("<src:dst[:opts]>")
                        .repeatable(),
                    FlagSpec::both("-e", "--env", "Set an environment variable")
                        .arg("<KEY=VALUE>")
                        .repeatable(),
                    FlagSpec::long("--name", "Assign a name to the container").arg("<name>"),
                    FlagSpec::both("-w", "--workdir", "Working directory inside the container")
                        .arg("<dir>"),
                    FlagSpec::long("--pod", "Run container in an existing pod").arg("<pod>"),
                    FlagSpec::long("--network", "Connect container to a network").arg("<net>"),
                    FlagSpec::long("--userns", "User namespace mode (e.g. keep-id)").arg("<mode>"),
                ])
                .examples(&[
                    "podman run --rm -it alpine sh",
                    "podman run -d -p 8080:80 --name web nginx",
                    "podman run --rm -v \"$PWD\":/work:Z -w /work rust:1.85 cargo test",
                ]),
            CommandSpec::new("ps", "List containers")
                .flags(&[
                    FlagSpec::both("-a", "--all", "Show all containers, including stopped"),
                    FlagSpec::both("-p", "--pod", "Print the pod name and ID"),
                    FlagSpec::both("-q", "--quiet", "Only display container IDs"),
                    FlagSpec::both("-f", "--filter", "Filter output").arg("<filter>"),
                    FlagSpec::long("--format", "Format output with Go template").arg("<template>"),
                ])
                .examples(&["podman ps -a", "podman ps -p"]),
            CommandSpec::new("exec", "Run a process in a running container")
                .args("<container> <command> [<args>...]")
                .flags(&[
                    FlagSpec::both("-i", "--interactive", "Keep STDIN open"),
                    FlagSpec::both("-t", "--tty", "Allocate a pseudo-TTY"),
                    FlagSpec::both("-u", "--user", "Run as <user>").arg("<user>"),
                    FlagSpec::both("-e", "--env", "Set an environment variable")
                        .arg("<KEY=VALUE>")
                        .repeatable(),
                    FlagSpec::both("-w", "--workdir", "Working directory inside container")
                        .arg("<dir>"),
                ])
                .examples(&["podman exec -it web sh"]),
            CommandSpec::new(
                "build",
                "Build an image using a Containerfile or Dockerfile",
            )
            .args("<context>")
            .flags(&[
                FlagSpec::both("-t", "--tag", "Name and tag for the built image")
                    .arg("<name:tag>")
                    .repeatable(),
                FlagSpec::both("-f", "--file", "Path to Containerfile/Dockerfile").arg("<path>"),
                FlagSpec::long("--build-arg", "Set build-time variable")
                    .arg("<KEY=VALUE>")
                    .repeatable(),
                FlagSpec::long("--no-cache", "Do not use existing cached images"),
                FlagSpec::long("--platform", "Target platform (e.g. linux/amd64)").arg("<os/arch>"),
                FlagSpec::long("--target", "Set target build stage to build").arg("<stage>"),
            ])
            .examples(&[
                "podman build -t myapp:dev .",
                "podman build -f Containerfile .",
            ]),
            CommandSpec::new("logs", "Fetch the logs of one or more containers")
                .args("<container>...")
                .flags(&[
                    FlagSpec::both("-f", "--follow", "Follow log output"),
                    FlagSpec::long("--tail", "Number of lines from the end").arg("<n>"),
                    FlagSpec::long("--since", "Show logs since timestamp or duration")
                        .arg("<time>"),
                    FlagSpec::both("-t", "--timestamps", "Show timestamps"),
                ])
                .examples(&["podman logs -f --tail 100 web"]),
            CommandSpec::new("images", "List images in local storage")
                .flags(&[
                    FlagSpec::both("-a", "--all", "Show all images including intermediates"),
                    FlagSpec::both("-q", "--quiet", "Only display numeric image IDs"),
                    FlagSpec::both("-f", "--filter", "Filter output").arg("<filter>"),
                ])
                .examples(&["podman images"]),
            CommandSpec::new("rm", "Remove one or more containers")
                .args("<container>...")
                .flags(&[
                    FlagSpec::both("-f", "--force", "Force removal of running containers"),
                    FlagSpec::both("-a", "--all", "Remove all containers"),
                    FlagSpec::both("-v", "--volumes", "Remove anonymous volumes"),
                ])
                .examples(&["podman rm -f web"]),
            CommandSpec::new("rmi", "Remove one or more images from local storage")
                .args("<image>...")
                .flags(&[
                    FlagSpec::both("-f", "--force", "Force removal of the image"),
                    FlagSpec::both("-a", "--all", "Remove all images in local storage"),
                ])
                .examples(&["podman rmi myapp:old"]),
            CommandSpec::new("pull", "Pull an image from a registry")
                .args("<image>")
                .examples(&["podman pull docker.io/library/alpine:latest"]),
            CommandSpec::new("push", "Push an image to a registry")
                .args("<image> [<destination>]")
                .examples(&["podman push ghcr.io/user/app:latest"]),
            CommandSpec::new("stop", "Stop one or more running containers")
                .args("<container>...")
                .flags(&[
                    FlagSpec::both("-a", "--all", "Stop all running containers"),
                    FlagSpec::both("-t", "--time", "Seconds to wait before killing").arg("<sec>"),
                ])
                .examples(&["podman stop web"]),
            CommandSpec::new("start", "Start one or more stopped containers")
                .args("<container>...")
                .flags(&[FlagSpec::both(
                    "-a",
                    "--attach",
                    "Attach container's stdout/stderr",
                )])
                .examples(&["podman start web"]),
            CommandSpec::new("inspect", "Display low-level configuration of an object")
                .args("<name>...")
                .flags(&[
                    FlagSpec::both("-f", "--format", "Format output with Go template")
                        .arg("<template>"),
                    FlagSpec::both("-t", "--type", "Object type (container|image|pod|volume)")
                        .arg("<type>"),
                ])
                .examples(&["podman inspect web"]),
            CommandSpec::new("pod", "Manage pods")
                .args("<create | ps | start | stop | rm | logs | prune>")
                .subcommands(&[
                    CommandSpec::new("ps", "List pods").examples(&["podman pod ps"]),
                    CommandSpec::new("create", "Create a new empty pod")
                        .flags(&[
                            FlagSpec::long("--name", "Assign a name to the pod").arg("<name>"),
                            FlagSpec::both("-p", "--publish", "Publish a port")
                                .arg("<host:container>")
                                .repeatable(),
                        ])
                        .examples(&["podman pod create --name stack -p 8080:80"]),
                    CommandSpec::new("rm", "Remove one or more pods")
                        .args("<pod>...")
                        .flags(&[FlagSpec::both("-f", "--force", "Force removal")])
                        .examples(&["podman pod rm -f stack"]),
                    CommandSpec::new("stop", "Stop one or more pods")
                        .args("<pod>...")
                        .examples(&["podman pod stop stack"]),
                    CommandSpec::new("prune", "Remove all stopped pods")
                        .examples(&["podman pod prune"]),
                ])
                .examples(&["podman pod ps"]),
            CommandSpec::new("machine", "Manage Podman virtual machines")
                .args("<init | start | stop | ls | ssh | rm>")
                .subcommands(&[
                    CommandSpec::new("init", "Initialize a new virtual machine")
                        .examples(&["podman machine init"]),
                    CommandSpec::new("start", "Start a virtual machine")
                        .examples(&["podman machine start"]),
                    CommandSpec::new("stop", "Stop a virtual machine")
                        .examples(&["podman machine stop"]),
                    CommandSpec::new("ls", "List virtual machines")
                        .aliases(&["list"])
                        .examples(&["podman machine ls"]),
                    CommandSpec::new("ssh", "SSH into a virtual machine")
                        .examples(&["podman machine ssh"]),
                ])
                .examples(&["podman machine start", "podman machine ls"]),
            CommandSpec::new("system", "Manage Podman system resources")
                .args("<df | info | prune | events>")
                .subcommands(&[
                    CommandSpec::new("df", "Show Podman disk usage")
                        .examples(&["podman system df"]),
                    CommandSpec::new("info", "Display Podman system information")
                        .examples(&["podman system info"]),
                    CommandSpec::new("prune", "Remove unused containers, pods, and images")
                        .flags(&[
                            FlagSpec::both("-a", "--all", "Remove all unused images too"),
                            FlagSpec::both("-f", "--force", "Do not prompt for confirmation"),
                            FlagSpec::long("--volumes", "Prune unused volumes too"),
                        ])
                        .examples(&["podman system prune -a"]),
                ])
                .examples(&["podman system df", "podman system prune"]),
            CommandSpec::new("kube", "Play or generate Kubernetes YAML")
                .args("<play | generate | down>")
                .subcommands(&[
                    CommandSpec::new("play", "Create containers and pods from Kubernetes YAML")
                        .args("<file>")
                        .examples(&["podman kube play pod.yaml"]),
                    CommandSpec::new("generate", "Generate Kubernetes YAML from containers/pods")
                        .args("<name>...")
                        .examples(&["podman kube generate stack"]),
                ])
                .examples(&["podman kube play pod.yaml"]),
        ])
        .examples(&["podman ps -a", "podman run --rm -it alpine sh"]);

/// `psql` (PostgreSQL interactive terminal).
pub static PSQL: CommandSpec = CommandSpec::new("psql", "PostgreSQL interactive terminal")
    .args("[<dbname> [<username>]]")
    .flags(&[
        FlagSpec::both("-h", "--host", "Database server host or socket directory").arg("<host>"),
        FlagSpec::both("-p", "--port", "Database server port").arg("<port>"),
        FlagSpec::both("-U", "--username", "Database user name").arg("<user>"),
        FlagSpec::both("-d", "--dbname", "Database name or connection URI").arg("<dbname>"),
        FlagSpec::both(
            "-c",
            "--command",
            "Run a single SQL or meta command and exit",
        )
        .arg("<sql>")
        .repeatable(),
        FlagSpec::both("-f", "--file", "Execute commands from <file> and exit")
            .arg("<file>")
            .repeatable(),
        FlagSpec::both("-l", "--list", "List available databases and exit"),
        FlagSpec::both("-v", "--set", "Set a psql variable (e.g. ON_ERROR_STOP=1)")
            .arg("<name=value>")
            .repeatable(),
        FlagSpec::both(
            "-1",
            "--single-transaction",
            "Execute script as a single transaction",
        ),
        FlagSpec::both("-X", "--no-psqlrc", "Do not read ~/.psqlrc startup file"),
        FlagSpec::both("-A", "--no-align", "Unaligned table output mode"),
        FlagSpec::long("--csv", "CSV table output mode"),
        FlagSpec::both(
            "-F",
            "--field-separator",
            "Field separator for unaligned output",
        )
        .arg("<str>"),
        FlagSpec::both(
            "-t",
            "--tuples-only",
            "Print rows only without headers or footers",
        ),
        FlagSpec::both("-x", "--expanded", "Turn on expanded table display"),
        FlagSpec::both("-H", "--html", "HTML table output mode"),
        FlagSpec::both("-P", "--pset", "Set printing option (e.g. pager=off)")
            .arg("<var=arg>")
            .repeatable(),
        FlagSpec::both("-o", "--output", "Send query results to <file>").arg("<file>"),
        FlagSpec::both("-q", "--quiet", "Run quietly (only print query output)"),
        FlagSpec::both("-e", "--echo-queries", "Echo commands sent to the server"),
        FlagSpec::both("-a", "--echo-all", "Echo all input from script"),
        FlagSpec::both("-w", "--no-password", "Never prompt for a password"),
        FlagSpec::both("-W", "--password", "Force a password prompt"),
        FlagSpec::both("-V", "--version", "Print psql version"),
    ])
    .examples(&[
        "psql -h localhost -U postgres -d app",
        "psql -d app -c 'SELECT count(*) FROM users;'",
        "psql -v ON_ERROR_STOP=1 -1 -f schema.sql app",
        "psql --csv -d app -c 'SELECT * FROM users' -o users.csv",
    ]);

/// `sqlite3` (SQLite command-line shell).
pub static SQLITE3: CommandSpec = CommandSpec::new("sqlite3", "SQLite command-line database shell")
    .args("[<database> [<sql>...]]")
    .flags(&[
        FlagSpec::long("-readonly", "Open the database in read-only mode"),
        FlagSpec::long("-header", "Turn column headers on"),
        FlagSpec::long("-noheader", "Turn column headers off"),
        FlagSpec::long("-column", "Set output mode to aligned columns"),
        FlagSpec::long("-box", "Set output mode to Unicode box-drawing table"),
        FlagSpec::long("-table", "Set output mode to ASCII table"),
        FlagSpec::long("-markdown", "Set output mode to Markdown table"),
        FlagSpec::long("-csv", "Set output mode to CSV"),
        FlagSpec::long("-json", "Set output mode to JSON array"),
        FlagSpec::long("-line", "Set output mode to one value per line"),
        FlagSpec::long("-list", "Set output mode to delimiter-separated list"),
        FlagSpec::long("-tabs", "Set output mode to tab-separated values"),
        FlagSpec::long("-separator", "Set output column separator").arg("<sep>"),
        FlagSpec::long("-newline", "Set output row separator").arg("<sep>"),
        FlagSpec::long("-nullvalue", "Text string to display for NULL values").arg("<text>"),
        FlagSpec::long("-cmd", "Run dot-command or SQL before reading stdin")
            .arg("<cmd>")
            .repeatable(),
        FlagSpec::long("-init", "Read and process startup commands from <file>").arg("<file>"),
        FlagSpec::long("-noinit", "Do not read ~/.sqliterc at startup"),
        FlagSpec::long("-bail", "Stop after hitting an error"),
        FlagSpec::long("-batch", "Force batch I/O mode"),
        FlagSpec::long("-echo", "Print SQL statements before executing them"),
        FlagSpec::long("-ifexists", "Only open if the database file already exists"),
        FlagSpec::long("-safe", "Enable safe-mode restricting file access"),
        FlagSpec::long("-version", "Show SQLite version"),
    ])
    .examples(&[
        "sqlite3 -readonly -box app.db 'SELECT * FROM users LIMIT 10;'",
        "sqlite3 -json app.db 'SELECT id, name FROM items;'",
        "sqlite3 -csv -header app.db 'SELECT * FROM events;' > events.csv",
        "sqlite3 -bail app.db < migrations.sql",
    ]);

/// `openssl` (cryptography and TLS/SSL toolkit).
pub static OPENSSL: CommandSpec =
    CommandSpec::new("openssl", "Cryptography and TLS/SSL command-line toolkit")
        .args("<command> [<options>]")
        .subcommands(&[
            CommandSpec::new("x509", "Inspect, convert, or sign X.509 certificates")
                .flags(&[
                    FlagSpec::long("-in", "Input certificate file").arg("<file>"),
                    FlagSpec::long("-out", "Output file").arg("<file>"),
                    FlagSpec::long("-inform", "Input format (PEM|DER)").arg("<fmt>"),
                    FlagSpec::long("-outform", "Output format (PEM|DER)").arg("<fmt>"),
                    FlagSpec::long("-text", "Print the certificate in human-readable form"),
                    FlagSpec::long("-noout", "Suppress printing the encoded certificate"),
                    FlagSpec::long("-dates", "Print notBefore and notAfter validity dates"),
                    FlagSpec::long("-enddate", "Print the certificate expiration date"),
                    FlagSpec::long("-subject", "Print the subject distinguished name"),
                    FlagSpec::long("-issuer", "Print the issuer distinguished name"),
                    FlagSpec::long("-fingerprint", "Print the certificate digest fingerprint"),
                    FlagSpec::long(
                        "-ext",
                        "Print specific X.509 extensions (e.g. subjectAltName)",
                    )
                    .arg("<ext>"),
                ])
                .examples(&[
                    "openssl x509 -in cert.pem -text -noout",
                    "openssl x509 -in cert.pem -dates -subject -noout",
                ]),
            CommandSpec::new(
                "s_client",
                "Connect to a remote TLS/SSL server for debugging",
            )
            .flags(&[
                FlagSpec::long("-connect", "Target host and port (host:port)").arg("<host:port>"),
                FlagSpec::long("-servername", "TLS SNI hostname to send").arg("<host>"),
                FlagSpec::long("-showcerts", "Display the full server certificate chain"),
                FlagSpec::long("-CAfile", "PEM file of trusted CA certificates").arg("<file>"),
                FlagSpec::long("-brief", "Print a brief connection summary"),
                FlagSpec::long("-starttls", "Use STARTTLS protocol (smtp|imap|postgres)")
                    .arg("<proto>"),
                FlagSpec::long("-verify", "Enable peer verification with max depth").arg("<depth>"),
            ])
            .examples(&[
                "openssl s_client -connect example.com:443 -servername example.com -brief",
                "openssl s_client -connect example.com:443 -showcerts",
            ]),
            CommandSpec::new(
                "req",
                "Create or inspect PKCS#10 CSRs and self-signed certificates",
            )
            .flags(&[
                FlagSpec::long("-new", "Generate a new certificate signing request"),
                FlagSpec::long("-x509", "Output a self-signed certificate instead of a CSR"),
                FlagSpec::long("-newkey", "Generate a new key (e.g. rsa:4096 or ed25519)")
                    .arg("<spec>"),
                FlagSpec::long("-keyout", "Write the generated private key to <file>")
                    .arg("<file>"),
                FlagSpec::long("-key", "Existing private key file to sign with").arg("<file>"),
                FlagSpec::long("-in", "Input CSR file").arg("<file>"),
                FlagSpec::long("-out", "Output CSR or certificate file").arg("<file>"),
                FlagSpec::long("-noenc", "Do not encrypt the generated private key"),
                FlagSpec::long("-days", "Certificate validity duration in days").arg("<n>"),
                FlagSpec::long("-subj", "Set subject name (e.g. /CN=localhost)").arg("<subject>"),
                FlagSpec::long(
                    "-addext",
                    "Add an X.509 extension (e.g. subjectAltName=...)",
                )
                .arg("<ext>")
                .repeatable(),
                FlagSpec::long("-text", "Print the CSR in human-readable form"),
                FlagSpec::long("-noout", "Suppress printing the encoded CSR"),
            ])
            .examples(&[
                "openssl req -x509 -newkey rsa:4096 -noenc -days 365 -keyout key.pem -out cert.pem",
                "openssl req -in server.csr -text -noout",
            ]),
            CommandSpec::new("genpkey", "Generate a private key")
                .flags(&[
                    FlagSpec::long("-algorithm", "Key algorithm (RSA|ED25519|EC)").arg("<alg>"),
                    FlagSpec::long("-out", "Output private key file").arg("<file>"),
                    FlagSpec::long("-pkeyopt", "Algorithm-specific key option")
                        .arg("<opt:val>")
                        .repeatable(),
                    FlagSpec::long("-aes-256-cbc", "Encrypt the private key with AES-256-CBC"),
                ])
                .examples(&[
                    "openssl genpkey -algorithm ED25519 -out key.pem",
                    "openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 -out rsa.pem",
                ]),
            CommandSpec::new("dgst", "Compute message digests and sign or verify files")
                .args("[<file>...]")
                .flags(&[
                    FlagSpec::long("-sha256", "Use SHA-256 digest algorithm"),
                    FlagSpec::long("-sha512", "Use SHA-512 digest algorithm"),
                    FlagSpec::long("-sha1", "Use SHA-1 digest algorithm"),
                    FlagSpec::long("-md5", "Use MD5 digest algorithm"),
                    FlagSpec::long("-hex", "Print digest in hexadecimal format"),
                    FlagSpec::long("-binary", "Output raw binary digest"),
                    FlagSpec::long("-out", "Write output to <file>").arg("<file>"),
                    FlagSpec::long("-sign", "Sign digest using private key <file>").arg("<key>"),
                    FlagSpec::long("-verify", "Verify signature using public key <file>")
                        .arg("<key>"),
                    FlagSpec::long("-signature", "Signature file to verify").arg("<file>"),
                ])
                .examples(&["openssl dgst -sha256 release.tar.gz"]),
            CommandSpec::new("enc", "Encrypt or decrypt data using symmetric ciphers")
                .flags(&[
                    FlagSpec::long("-aes-256-cbc", "Use AES-256-CBC cipher"),
                    FlagSpec::short("-e", "Encrypt input data"),
                    FlagSpec::short("-d", "Decrypt input data"),
                    FlagSpec::long("-in", "Input file").arg("<file>"),
                    FlagSpec::long("-out", "Output file").arg("<file>"),
                    FlagSpec::long("-pbkdf2", "Use PBKDF2 key derivation"),
                    FlagSpec::long("-base64", "Base64 encode/decode output"),
                    FlagSpec::long("-salt", "Use a salt in key derivation"),
                ])
                .examples(&[
                    "openssl enc -aes-256-cbc -pbkdf2 -in secret.txt -out secret.enc",
                    "openssl enc -d -aes-256-cbc -pbkdf2 -in secret.enc -out secret.txt",
                ]),
            CommandSpec::new(
                "rand",
                "Generate cryptographically strong pseudo-random bytes",
            )
            .args("<numbytes>")
            .flags(&[
                FlagSpec::long("-hex", "Format output as hexadecimal"),
                FlagSpec::long("-base64", "Format output as Base64"),
                FlagSpec::long("-out", "Write random bytes to <file>").arg("<file>"),
            ])
            .examples(&["openssl rand -hex 32", "openssl rand -base64 24"]),
            CommandSpec::new("pkcs12", "Create or parse PKCS#12 (.p12/.pfx) bundles")
                .flags(&[
                    FlagSpec::long("-in", "Input file").arg("<file>"),
                    FlagSpec::long("-out", "Output file").arg("<file>"),
                    FlagSpec::long("-export", "Create a PKCS#12 file instead of parsing one"),
                    FlagSpec::long("-inkey", "Private key file to include").arg("<file>"),
                    FlagSpec::long("-noenc", "Do not encrypt extracted private keys"),
                    FlagSpec::long("-nocerts", "Do not output certificates"),
                    FlagSpec::long("-nokeys", "Do not output private keys"),
                ])
                .examples(&["openssl pkcs12 -in bundle.p12 -noenc -out cert.pem"]),
            CommandSpec::new("verify", "Verify certificate chains against trusted CAs")
                .args("<cert>...")
                .flags(&[
                    FlagSpec::long("-CAfile", "Trusted CA certificate file").arg("<file>"),
                    FlagSpec::long("-untrusted", "Intermediate certificate file").arg("<file>"),
                    FlagSpec::long("-verbose", "Show extra verification details"),
                ])
                .examples(&["openssl verify -CAfile ca.pem cert.pem"]),
            CommandSpec::new("version", "Print OpenSSL version and build details")
                .flags(&[FlagSpec::short(
                    "-a",
                    "Show all build and platform information",
                )])
                .examples(&["openssl version -a"]),
        ])
        .examples(&[
            "openssl x509 -in cert.pem -text -noout",
            "openssl rand -hex 32",
            "openssl s_client -connect example.com:443 -brief",
        ]);

/// `terraform` / `tofu` (infrastructure as code).
pub static TERRAFORM: CommandSpec =
    CommandSpec::new("terraform", "Provision and manage infrastructure as code")
        .aliases(&["tofu"])
        .args("<command> [<args>]")
        .flags(&[
            FlagSpec::long("-chdir", "Switch to <dir> before executing subcommand").arg("<dir>"),
            FlagSpec::long("-version", "Show Terraform version information"),
        ])
        .subcommands(&[
            CommandSpec::new(
                "init",
                "Initialize a working directory and download providers",
            )
            .flags(&[
                FlagSpec::long("-upgrade", "Upgrade modules and provider plugins"),
                FlagSpec::long("-reconfigure", "Reconfigure backend, ignoring saved state"),
                FlagSpec::long("-migrate-state", "Migrate state to a new backend config"),
                FlagSpec::long("-backend", "Enable or disable backend initialization")
                    .arg("<bool>"),
                FlagSpec::long("-backend-config", "Backend configuration file or key=value")
                    .arg("<path|k=v>")
                    .repeatable(),
                FlagSpec::long("-input", "Ask for input if necessary (true|false)").arg("<bool>"),
            ])
            .examples(&[
                "terraform init",
                "terraform init -upgrade",
                "terraform init -reconfigure",
            ]),
            CommandSpec::new("plan", "Show changes required by the current configuration")
                .flags(&[
                    FlagSpec::long("-out", "Write the generated plan to <file>").arg("<file>"),
                    FlagSpec::long("-var", "Set a variable value (key=value)")
                        .arg("<k=v>")
                        .repeatable(),
                    FlagSpec::long("-var-file", "Load variable values from <file>")
                        .arg("<file>")
                        .repeatable(),
                    FlagSpec::long("-target", "Limit planning to a resource address")
                        .arg("<addr>")
                        .repeatable(),
                    FlagSpec::long("-destroy", "Generate a plan to destroy all managed objects"),
                    FlagSpec::long(
                        "-refresh-only",
                        "Check remote objects without planning edits",
                    ),
                    FlagSpec::long(
                        "-detailed-exitcode",
                        "Return exit code 2 when changes exist",
                    ),
                    FlagSpec::long("-compact-warnings", "Show warnings in compact form"),
                ])
                .examples(&[
                    "terraform plan -out=tfplan",
                    "terraform plan -var-file=prod.tfvars",
                    "terraform plan -destroy",
                ]),
            CommandSpec::new("apply", "Create or update infrastructure")
                .args("[<plan-file>]")
                .flags(&[
                    FlagSpec::long("-auto-approve", "Skip interactive approval before applying"),
                    FlagSpec::long("-var", "Set a variable value (key=value)")
                        .arg("<k=v>")
                        .repeatable(),
                    FlagSpec::long("-var-file", "Load variable values from <file>")
                        .arg("<file>")
                        .repeatable(),
                    FlagSpec::long("-target", "Limit apply to a resource address")
                        .arg("<addr>")
                        .repeatable(),
                    FlagSpec::long("-replace", "Force replacement of a resource address")
                        .arg("<addr>")
                        .repeatable(),
                    FlagSpec::long("-refresh-only", "Update state to match remote objects only"),
                    FlagSpec::long("-parallelism", "Limit concurrent operations").arg("<n>"),
                ])
                .examples(&[
                    "terraform apply tfplan",
                    "terraform apply -auto-approve",
                    "terraform apply -var-file=staging.tfvars",
                ]),
            CommandSpec::new("destroy", "Destroy previously created infrastructure")
                .flags(&[
                    FlagSpec::long(
                        "-auto-approve",
                        "Skip interactive approval before destroying",
                    ),
                    FlagSpec::long("-var", "Set a variable value (key=value)")
                        .arg("<k=v>")
                        .repeatable(),
                    FlagSpec::long("-var-file", "Load variable values from <file>")
                        .arg("<file>")
                        .repeatable(),
                    FlagSpec::long("-target", "Limit destroy to a resource address")
                        .arg("<addr>")
                        .repeatable(),
                ])
                .examples(&["terraform destroy", "terraform destroy -target=module.demo"]),
            CommandSpec::new("fmt", "Reformat configuration files to canonical style")
                .args("[<dir | file>]")
                .flags(&[
                    FlagSpec::long("-recursive", "Also process files in subdirectories"),
                    FlagSpec::long("-check", "Exit non-zero if any input is not formatted"),
                    FlagSpec::long("-diff", "Display diffs of formatting changes"),
                    FlagSpec::long("-list", "List files whose formatting differs (true|false)")
                        .arg("<bool>"),
                ])
                .examples(&["terraform fmt -recursive", "terraform fmt -check -diff"]),
            CommandSpec::new(
                "validate",
                "Validate the configuration files in a directory",
            )
            .flags(&[FlagSpec::long(
                "-json",
                "Produce validation output in JSON format",
            )])
            .examples(&["terraform validate", "terraform validate -json"]),
            CommandSpec::new("output", "Show output values from root module state")
                .args("[<name>]")
                .flags(&[
                    FlagSpec::long("-raw", "Print a single string output without quotes"),
                    FlagSpec::long("-json", "Print outputs in JSON format"),
                ])
                .examples(&["terraform output", "terraform output -raw vpc_id"]),
            CommandSpec::new("show", "Inspect current state or a saved plan file")
                .args("[<path>]")
                .flags(&[FlagSpec::long(
                    "-json",
                    "Print state or plan in JSON format",
                )])
                .examples(&["terraform show", "terraform show -json tfplan"]),
            CommandSpec::new("state", "Advanced state management")
                .args("<list | show | mv | rm | pull | push>")
                .subcommands(&[
                    CommandSpec::new("list", "List resources in state")
                        .args("[<address>...]")
                        .examples(&["terraform state list"]),
                    CommandSpec::new("show", "Show attributes of a single resource in state")
                        .args("<address>")
                        .examples(&["terraform state show aws_instance.web"]),
                    CommandSpec::new("mv", "Move an item in state")
                        .args("<source> <destination>")
                        .examples(&["terraform state mv aws_s3_bucket.old aws_s3_bucket.new"]),
                    CommandSpec::new("rm", "Remove instances from state without destroying them")
                        .args("<address>...")
                        .examples(&["terraform state rm aws_instance.legacy"]),
                    CommandSpec::new("pull", "Download and print the current remote state")
                        .examples(&["terraform state pull"]),
                ])
                .examples(&["terraform state list", "terraform state show aws_vpc.main"]),
            CommandSpec::new("workspace", "Manage Terraform workspaces")
                .args("<list | select | new | delete | show>")
                .subcommands(&[
                    CommandSpec::new("list", "List workspaces")
                        .examples(&["terraform workspace list"]),
                    CommandSpec::new("select", "Switch to an existing workspace")
                        .args("<name>")
                        .examples(&["terraform workspace select prod"]),
                    CommandSpec::new("new", "Create a new workspace")
                        .args("<name>")
                        .examples(&["terraform workspace new staging"]),
                    CommandSpec::new("delete", "Delete an existing workspace")
                        .args("<name>")
                        .examples(&["terraform workspace delete old-env"]),
                    CommandSpec::new("show", "Show the current workspace name")
                        .examples(&["terraform workspace show"]),
                ])
                .examples(&[
                    "terraform workspace list",
                    "terraform workspace select prod",
                ]),
            CommandSpec::new("import", "Associate an existing remote resource with state")
                .args("<address> <id>")
                .flags(&[
                    FlagSpec::long("-var", "Set a variable value (key=value)")
                        .arg("<k=v>")
                        .repeatable(),
                    FlagSpec::long("-var-file", "Load variable values from <file>")
                        .arg("<file>")
                        .repeatable(),
                ])
                .examples(&["terraform import aws_s3_bucket.assets my-bucket"]),
            CommandSpec::new("providers", "Show providers required by the configuration")
                .examples(&["terraform providers"]),
        ])
        .examples(&[
            "terraform plan -out=tfplan",
            "terraform apply tfplan",
            "terraform fmt -check -recursive",
        ]);

/// `gpg` (`GnuPG` `OpenPGP` encryption and signing tool).
pub static GPG: CommandSpec =
    CommandSpec::new("gpg", "OpenPGP encryption, decryption, and signing tool")
        .args("[<options>] [<file>...]")
        .flags(&[
            FlagSpec::both("-s", "--sign", "Make a signature"),
            FlagSpec::long("--clear-sign", "Make a clear-text signature"),
            FlagSpec::both("-b", "--detach-sign", "Make a detached signature"),
            FlagSpec::both("-e", "--encrypt", "Encrypt data for one or more recipients"),
            FlagSpec::both("-c", "--symmetric", "Encrypt with a symmetric cipher only"),
            FlagSpec::both("-d", "--decrypt", "Decrypt data"),
            FlagSpec::long("--verify", "Verify a signature"),
            FlagSpec::both("-k", "--list-keys", "List public keys"),
            FlagSpec::both("-K", "--list-secret-keys", "List secret keys"),
            FlagSpec::long("--fingerprint", "List keys and their fingerprints"),
            FlagSpec::long("--export", "Export public keys"),
            FlagSpec::long("--export-secret-keys", "Export secret keys"),
            FlagSpec::long("--import", "Import or merge keys"),
            FlagSpec::long(
                "--full-generate-key",
                "Generate a new key pair interactively",
            ),
            FlagSpec::long("--edit-key", "Edit key properties and trust").arg("<key>"),
            FlagSpec::long("--delete-keys", "Remove keys from the public keyring"),
            FlagSpec::long("--card-status", "Show status of an OpenPGP smartcard"),
            FlagSpec::both("-a", "--armor", "Create ASCII-armored output"),
            FlagSpec::both("-o", "--output", "Write output to <file>").arg("<file>"),
            FlagSpec::both("-r", "--recipient", "Encrypt for <user-id>")
                .arg("<user-id>")
                .repeatable(),
            FlagSpec::both("-u", "--local-user", "Use <user-id> to sign or decrypt")
                .arg("<user-id>"),
            FlagSpec::both("-n", "--dry-run", "Do not make any changes"),
            FlagSpec::both("-v", "--verbose", "Verbose output").repeatable(),
            FlagSpec::both("-q", "--quiet", "Be more quiet"),
        ])
        .examples(&[
            "gpg --list-secret-keys --fingerprint",
            "gpg -e -a -r alice@example.com secret.txt",
            "gpg -d -o secret.txt secret.txt.asc",
            "gpg --detach-sign -a release.tar.gz",
        ]);
