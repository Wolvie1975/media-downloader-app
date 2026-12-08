# Ferry server setup

Make the server account read-only and limited to the two drives. This protects the server from any client using this login, not just Ferry.

```bash
# On the server
sudo useradd -m -s /usr/sbin/nologin ferry
sudo mkdir -p /srv/ferry/{media1,media2}
sudo chown root:root /srv/ferry && sudo chmod 755 /srv/ferry
```

```
# /etc/fstab
/mnt/media1  /srv/ferry/media1  none  bind,ro  0 0
/mnt/media2  /srv/ferry/media2  none  bind,ro  0 0
```

```
# /etc/ssh/sshd_config (then: sudo systemctl reload sshd)
Match User ferry
    ChrootDirectory /srv/ferry
    ForceCommand internal-sftp -R
    AllowTcpForwarding no
    X11Forwarding no
```

In Ferry, the site's roots are then `/media1` and `/media2` (paths inside the chroot). `-R` makes the SFTP session read-only and the `ro` bind mounts make the drives read-only too.

For an FTP server (vsftpd): `chroot_local_user=YES`, `local_root=/srv/ferry`, `write_enable=NO`, and FTPS with `ssl_enable=YES`, `force_local_data_ssl=YES`, `force_local_logins_ssl=YES`.
