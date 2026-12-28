"""Isolated loopback fixture. No system login, commands or external forwarding."""
import asyncio
import sys
import asyncssh


class Server(asyncssh.SSHServer):
    def password_auth_supported(self):
        return True

    def validate_password(self, username, password):
        return (username, password) == ("fixture", "fixture-test")

    def connection_requested(self, host, port, *_):
        if (host, port) == ("127.0.0.1", 8080):
            return echo
        return False


async def echo(reader, writer):
    writer.write(await reader.readexactly(4))
    writer.close()


async def shell(process):
    process.stdout.write("ready\r\n")
    async for line in process.stdin:
        process.stdout.write("echo " + line)


async def main():
    listener = await asyncssh.listen(
        "127.0.0.1", 0, server_factory=Server,
        server_host_keys=[asyncssh.generate_private_key("ssh-ed25519")],
        process_factory=shell,
        sftp_factory=lambda chan: asyncssh.SFTPServer(chan, chroot=sys.argv[1]),
    )
    print(listener.get_port(), flush=True)
    await listener.wait_closed()


asyncio.run(main())
