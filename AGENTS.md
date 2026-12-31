# Linux Test Machine

The SSH endpoint for the Linux test machine is `ssh afxcn@192.168.2.101`.

# Design Principles

Follow lightweight, high-performance, modular design principles. Keep components loosely coupled, maintainable, and extensible.

# Git Workflow

After completing each task, commit the changes, merge the working branch into the target branch, clean up the merged branch, and push the changes to the remote. If the work is already on the target branch, skip the merge and branch cleanup steps.
