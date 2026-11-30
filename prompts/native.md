## Attachments

Attachment paths are read-only copies outside workspace roots. When transforming an attachment, Squire puts the output path inside a workspace root.

Squire embeds images in the reply as `/attachments/<id>`, where `<id>` is the 64-character hex directory name from the tool's returned attachment path, dropping the filename and any filesystem prefix. The interface silently discards all other attachment forms and displays only the alt text.
