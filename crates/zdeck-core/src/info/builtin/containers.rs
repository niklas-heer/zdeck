//! Built-in specs for container and cluster tooling: `docker` and `kubectl`.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `docker` and its everyday subcommands.
pub static DOCKER: CommandSpec = CommandSpec::new("docker", "Build, run, and manage containers")
    .args("<command> [<args>]")
    .flags(&[
        FlagSpec::both("-H", "--host", "Daemon socket to connect to").arg("<host>"),
        FlagSpec::long("--context", "Use the named docker context").arg("<name>"),
    ])
    .subcommands(&[
        CommandSpec::new("run", "Create and run a new container from an image")
            .args("<image> [<command>] [<args>...]")
            .flags(&[
                FlagSpec::both("-d", "--detach", "Run in the background"),
                FlagSpec::both("-i", "--interactive", "Keep STDIN open"),
                FlagSpec::both("-t", "--tty", "Allocate a pseudo-TTY"),
                FlagSpec::long("--rm", "Remove the container when it exits"),
                FlagSpec::both("-p", "--publish", "Publish a port")
                    .arg("<host:container>")
                    .repeatable(),
                FlagSpec::both("-v", "--volume", "Bind mount a volume")
                    .arg("<src:dst>")
                    .repeatable(),
                FlagSpec::both("-e", "--env", "Set an environment variable")
                    .arg("<KEY=VALUE>")
                    .repeatable(),
                FlagSpec::long("--name", "Name the container").arg("<name>"),
                FlagSpec::both("-w", "--workdir", "Working directory inside the container")
                    .arg("<dir>"),
                FlagSpec::long("--network", "Connect to a network").arg("<network>"),
                FlagSpec::long("--entrypoint", "Override the image entrypoint").arg("<cmd>"),
            ])
            .examples(&[
                "docker run --rm -it ubuntu:24.04 bash",
                "docker run -d -p 8080:80 --name web nginx",
                "docker run --rm -v \"$PWD\":/work -w /work alpine sh",
            ]),
        CommandSpec::new("ps", "List containers")
            .flags(&[
                FlagSpec::both("-a", "--all", "Show all containers, not just running"),
                FlagSpec::both("-q", "--quiet", "Only print container IDs"),
                FlagSpec::both("-f", "--filter", "Filter output").arg("<filter>"),
                FlagSpec::long("--format", "Format output with a Go template").arg("<template>"),
            ])
            .examples(&["docker ps -a", "docker ps --format '{{.Names}}'"]),
        CommandSpec::new("exec", "Run a command in a running container")
            .args("<container> <command> [<args>...]")
            .flags(&[
                FlagSpec::both("-i", "--interactive", "Keep STDIN open"),
                FlagSpec::both("-t", "--tty", "Allocate a pseudo-TTY"),
                FlagSpec::both("-u", "--user", "Run as <user>").arg("<user>"),
                FlagSpec::both("-e", "--env", "Set an environment variable")
                    .arg("<KEY=VALUE>")
                    .repeatable(),
                FlagSpec::both("-w", "--workdir", "Working directory inside the container")
                    .arg("<dir>"),
            ])
            .examples(&["docker exec -it web sh", "docker exec -u root -it web bash"]),
        CommandSpec::new("build", "Build an image from a Dockerfile")
            .args("<context>")
            .flags(&[
                FlagSpec::both("-t", "--tag", "Name and optionally tag the image")
                    .arg("<name:tag>"),
                FlagSpec::both("-f", "--file", "Path to the Dockerfile").arg("<path>"),
                FlagSpec::long("--build-arg", "Set a build-time variable").arg("<KEY=VALUE>"),
                FlagSpec::long("--no-cache", "Do not use the build cache"),
                FlagSpec::long("--platform", "Target platform").arg("<os/arch>"),
                FlagSpec::long("--target", "Build up to the named stage").arg("<stage>"),
            ])
            .examples(&[
                "docker build -t zdeck:dev .",
                "docker build -f Dockerfile.ci .",
            ]),
        CommandSpec::new("compose", "Define and run multi-container applications")
            .args("<up | down | logs | ps | build | exec>")
            .flags(&[
                FlagSpec::both("-f", "--file", "Compose file to use")
                    .arg("<path>")
                    .repeatable(),
                FlagSpec::both("-p", "--project-name", "Project name").arg("<name>"),
                FlagSpec::long("--profile", "Enable a service profile")
                    .arg("<profile>")
                    .repeatable(),
            ])
            .subcommands(&[
                CommandSpec::new("up", "Create and start services")
                    .args("[<service>...]")
                    .flags(&[
                        FlagSpec::both("-d", "--detach", "Run in the background"),
                        FlagSpec::long("--build", "Build images before starting"),
                        FlagSpec::long("--force-recreate", "Recreate containers"),
                    ])
                    .examples(&["docker compose up -d --build"]),
                CommandSpec::new("down", "Stop and remove services")
                    .flags(&[
                        FlagSpec::both("-v", "--volumes", "Also remove named volumes"),
                        FlagSpec::long("--remove-orphans", "Remove undefined containers"),
                    ])
                    .examples(&["docker compose down -v"]),
                CommandSpec::new("logs", "View service output")
                    .args("[<service>...]")
                    .flags(&[
                        FlagSpec::both("-f", "--follow", "Follow log output"),
                        FlagSpec::short("-n", "Number of lines from the end").arg("<n>"),
                    ])
                    .examples(&["docker compose logs -f api"]),
                CommandSpec::new("ps", "List service containers")
                    .examples(&["docker compose ps", "docker compose ps --all"]),
                CommandSpec::new("build", "Build or rebuild services")
                    .args("[<service>...]")
                    .examples(&[
                        "docker compose build",
                        "docker compose build --no-cache api",
                    ]),
                CommandSpec::new("exec", "Run a command in a running service")
                    .args("<service> <command>")
                    .examples(&["docker compose exec db psql -U postgres"]),
                CommandSpec::new("pull", "Pull service images").examples(&["docker compose pull"]),
                CommandSpec::new("restart", "Restart services")
                    .args("[<service>...]")
                    .examples(&["docker compose restart api"]),
            ])
            .examples(&["docker compose up -d", "docker compose logs -f"]),
        CommandSpec::new("logs", "Fetch the logs of a container")
            .args("<container>")
            .flags(&[
                FlagSpec::both("-f", "--follow", "Follow log output"),
                FlagSpec::both("-n", "--tail", "Number of lines from the end").arg("<n>"),
                FlagSpec::long("--since", "Show logs since a timestamp or duration").arg("<time>"),
                FlagSpec::both("-t", "--timestamps", "Show timestamps"),
            ])
            .examples(&[
                "docker logs -f --tail 100 web",
                "docker logs --since 10m -t web",
            ]),
        CommandSpec::new("images", "List images")
            .flags(&[
                FlagSpec::both("-a", "--all", "Show all images, including intermediates"),
                FlagSpec::both("-q", "--quiet", "Only print image IDs"),
                FlagSpec::both("-f", "--filter", "Filter output").arg("<filter>"),
            ])
            .examples(&["docker images", "docker images -f dangling=true"]),
        CommandSpec::new("rm", "Remove one or more containers")
            .args("<container>...")
            .flags(&[
                FlagSpec::both("-f", "--force", "Force removal of a running container"),
                FlagSpec::both("-v", "--volumes", "Remove anonymous volumes"),
            ])
            .examples(&["docker rm -f web", "docker rm $(docker ps -aq)"]),
        CommandSpec::new("pull", "Download an image from a registry")
            .args("<image>[:<tag>]")
            .examples(&["docker pull postgres:16-alpine"]),
        CommandSpec::new("stop", "Stop running containers")
            .args("<container>...")
            .examples(&["docker stop web"]),
        CommandSpec::new("rmi", "Remove images")
            .args("<image>...")
            .examples(&["docker rmi myapp:old"]),
    ])
    .examples(&["docker ps -a", "docker run --rm -it alpine sh"]);

const NAMESPACE_FLAGS: &[FlagSpec] = &[
    FlagSpec::both("-n", "--namespace", "Namespace to use").arg("<namespace>"),
    FlagSpec::both("-A", "--all-namespaces", "Use all namespaces"),
    FlagSpec::both("-l", "--selector", "Filter by label selector").arg("<selector>"),
    FlagSpec::long("--context", "Kubeconfig context to use").arg("<context>"),
];

/// `kubectl` and its everyday subcommands.
pub static KUBECTL: CommandSpec = CommandSpec::new("kubectl", "Control Kubernetes clusters")
    .args("<command> [<type>] [<name>]")
    .flags(NAMESPACE_FLAGS)
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("get", "Display one or many resources")
            .args("<type> [<name>]")
            .flags(&[
                FlagSpec::both("-o", "--output", "Output format (wide|yaml|json|name)")
                    .arg("<format>"),
                FlagSpec::both("-n", "--namespace", "Namespace to use").arg("<namespace>"),
                FlagSpec::both("-A", "--all-namespaces", "List across all namespaces"),
                FlagSpec::both("-l", "--selector", "Filter by label selector").arg("<selector>"),
                FlagSpec::both("-w", "--watch", "Watch for changes"),
                FlagSpec::long("--show-labels", "Show labels as the last column"),
            ])
            .examples(&[
                "kubectl get pods -A",
                "kubectl get deploy api -o yaml",
                "kubectl get pods -n prod -w",
                "kubectl get svc -l app=api",
            ]),
        CommandSpec::new("describe", "Show details of a resource")
            .args("<type> [<name>]")
            .flags(NAMESPACE_FLAGS)
            .examples(&["kubectl describe pod api-7d9c", "kubectl describe nodes"]),
        CommandSpec::new("logs", "Print the logs of a container in a pod")
            .args("<pod> [-c <container>]")
            .flags(&[
                FlagSpec::both("-f", "--follow", "Stream the logs"),
                FlagSpec::both("-c", "--container", "Container name").arg("<container>"),
                FlagSpec::both(
                    "-p",
                    "--previous",
                    "Logs of the previous container instance",
                ),
                FlagSpec::long("--tail", "Number of recent lines to show").arg("<n>"),
                FlagSpec::long("--since", "Only logs newer than a duration").arg("<duration>"),
                FlagSpec::both("-n", "--namespace", "Namespace to use").arg("<namespace>"),
            ])
            .examples(&[
                "kubectl logs -f deploy/api",
                "kubectl logs api-7d9c -c sidecar --tail 50",
            ]),
        CommandSpec::new("apply", "Apply a configuration to resources")
            .flags(&[
                FlagSpec::both("-f", "--filename", "File, directory, or URL to apply")
                    .arg("<path>"),
                FlagSpec::both("-k", "--kustomize", "Apply a kustomization directory").arg("<dir>"),
                FlagSpec::long("--dry-run", "Preview without persisting (client|server)")
                    .arg("<mode>"),
                FlagSpec::long("--server-side", "Use server-side apply"),
                FlagSpec::both("-n", "--namespace", "Namespace to use").arg("<namespace>"),
            ])
            .examples(&[
                "kubectl apply -f k8s/",
                "kubectl apply -k overlays/prod",
                "kubectl apply --dry-run=client -f k8s/",
            ]),
        CommandSpec::new("exec", "Execute a command in a container")
            .args("<pod> -- <command> [<args>...]")
            .flags(&[
                FlagSpec::both("-i", "--stdin", "Pass stdin to the container"),
                FlagSpec::both("-t", "--tty", "Allocate a TTY"),
                FlagSpec::both("-c", "--container", "Container name").arg("<container>"),
                FlagSpec::both("-n", "--namespace", "Namespace to use").arg("<namespace>"),
            ])
            .examples(&[
                "kubectl exec -it api-7d9c -- sh",
                "kubectl exec -it api-7d9c -c sidecar -- sh",
            ]),
        CommandSpec::new("delete", "Delete resources")
            .args("<type> <name> | -f <path>")
            .flags(&[
                FlagSpec::both("-f", "--filename", "Delete resources defined in a file")
                    .arg("<path>"),
                FlagSpec::both("-n", "--namespace", "Namespace to use").arg("<namespace>"),
                FlagSpec::both("-l", "--selector", "Filter by label selector").arg("<selector>"),
                FlagSpec::long("--force", "Delete immediately without graceful shutdown"),
                FlagSpec::long("--all", "Delete all resources of the type"),
            ])
            .examples(&[
                "kubectl delete pod api-7d9c",
                "kubectl delete -f k8s/job.yaml",
            ]),
        CommandSpec::new("ctx", "Switch between kubeconfig contexts (kubectx plugin)")
            .args("[<context> | -]")
            .flags(&[
                FlagSpec::short("-c", "Show the current context"),
                FlagSpec::short("-d", "Delete a context").arg("<context>"),
            ])
            .examples(&["kubectl ctx prod-eu", "kubectl ctx -"]),
        CommandSpec::new("ns", "Switch the default namespace (kubens plugin)")
            .args("[<namespace> | -]")
            .examples(&["kubectl ns monitoring"]),
        CommandSpec::new("port-forward", "Forward local ports to a pod")
            .args("<pod | svc/name> <local:remote>")
            .examples(&["kubectl port-forward svc/api 8080:80"]),
        CommandSpec::new("rollout", "Manage the rollout of a resource")
            .args("<status | restart | undo | history> <resource>")
            .subcommands(&[
                CommandSpec::new("status", "Show rollout status")
                    .args("<resource>")
                    .examples(&["kubectl rollout status deploy/api"]),
                CommandSpec::new("restart", "Restart a resource")
                    .args("<resource>")
                    .examples(&["kubectl rollout restart deploy/api"]),
                CommandSpec::new("undo", "Roll back to a previous revision")
                    .args("<resource>")
                    .examples(&["kubectl rollout undo deploy/api"]),
                CommandSpec::new("history", "Show rollout history")
                    .args("<resource>")
                    .examples(&["kubectl rollout history deploy/api"]),
            ])
            .examples(&["kubectl rollout restart deploy/api"]),
        CommandSpec::new("config", "Modify kubeconfig files")
            .subcommands(&[
                CommandSpec::new("get-contexts", "List contexts")
                    .examples(&["kubectl config get-contexts"]),
                CommandSpec::new("current-context", "Print the current context")
                    .examples(&["kubectl config current-context"]),
                CommandSpec::new("use-context", "Switch the current context")
                    .args("<context>")
                    .examples(&["kubectl config use-context prod-eu"]),
            ])
            .examples(&["kubectl config use-context prod-eu"]),
    ])
    .examples(&["kubectl get pods -A", "kubectl logs -f deploy/api"]);
