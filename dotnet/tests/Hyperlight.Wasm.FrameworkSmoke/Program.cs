// Copyright 2026 The Hyperlight Authors.
// SPDX-License-Identifier: Apache-2.0

using Hyperlight.Wasm;
using Hyperlight.Wasm.FrameworkSmoke.Sample;
using Hyperlight.Wasm.FrameworkSmoke.Sample.ComponentSample.Example;

var assets = AppContext.BaseDirectory;
var host = new Host();
using var sandbox = new WasmSandbox(
    Path.Combine(assets, "component-sample-runtime"),
    new SandboxOptions
    {
        ScratchSize = 100 << 20,
        H2GPoolPages = 128,
        H2GQueueSize = 128,
    });
ExampleComponent.RegisterImports(sandbox, host);
sandbox.Load(File.ReadAllBytes(Path.Combine(assets, "component_sample.aot")));
var component = new ExampleComponent(sandbox);
Require(component.Adder.Add(20, 22) == 42, "guest export");
using var snapshot = sandbox.CreateSnapshot();
for (var i = 0; i < 10; i++)
{
    GC.Collect();
    GC.WaitForPendingFinalizers();
    Require(component.Adder.CallHost("hello") == "hello from component and host", "host callback after GC");
}
component.Adder.DoSomething(42);
Require(host.Printed.Single() == "42", "host import");
Require(component.Adder.Increment() == 1, "guest state");
sandbox.Restore(snapshot);
Require(component.Adder.Increment() == 1, "snapshot restore");

var failure = new InvalidDataException("host failure");
host.Failure = failure;
try
{
    component.Adder.CallHost("fail");
    throw new Exception("Host exception was not propagated.");
}
catch (HyperlightException e)
{
    Require(ReferenceEquals(e.InnerException, failure), "host exception identity");
}
host.Failure = null;
sandbox.Restore(snapshot);
Require(component.Adder.Add(1, 2) == 3, "restore after host exception");
using (var cancelled = new CancellationTokenSource())
{
    cancelled.Cancel();
    try
    {
        sandbox.Call("component-sample:example/adder#add", [new byte[4], new byte[4]], cancelled.Token);
        throw new Exception("Cancellation was not propagated.");
    }
    catch (OperationCanceledException)
    {
    }
}
using (var interrupt = sandbox.CreateInterruptHandle())
{
    Require(!interrupt.Kill(), "idle interrupt");
}
using (var running = new CancellationTokenSource())
{
    host.Cancel = running.Cancel;
    var hello = System.Text.Encoding.UTF8.GetBytes("hello");
    byte[] argument = [.. BitConverter.GetBytes((uint)hello.Length), .. hello];
    try
    {
        sandbox.Call("component-sample:example/adder#call-host", [argument], running.Token);
        throw new Exception("Running guest ignored cancellation.");
    }
    catch (OperationCanceledException)
    {
    }
    host.Cancel = null;
}
sandbox.Restore(snapshot);
Require(component.Adder.Add(1, 2) == 3, "restore after cancellation");
sandbox.Dispose();
try
{
    component.Adder.Add(1, 2);
    throw new Exception("Disposed sandbox accepted a call.");
}
catch (ObjectDisposedException)
{
}
Console.WriteLine("OK: exports, imports, GC callbacks, exceptions, snapshots, cancellation, disposal");

static void Require(bool condition, string message)
{
    if (!condition) throw new Exception(message);
}

sealed class Host : IHost
{
    public List<string> Printed { get; } = [];
    public Exception? Failure { get; set; }
    public Action? Cancel { get; set; }

    public void Print(string message) => Printed.Add(message);

    public string HostFunction(string input)
    {
        GC.Collect();
        if (Failure is { } failure) throw failure;
        Cancel?.Invoke();
        return input + " and host";
    }
}
