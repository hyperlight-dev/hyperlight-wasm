// Copyright 2026 The Hyperlight Authors.
// SPDX-License-Identifier: Apache-2.0

using System.Text;
using Hyperlight.Wasm.Tests.Sample;
using Hyperlight.Wasm.Tests.Sample.ComponentSample.Example;
using Xunit;

namespace Hyperlight.Wasm.Tests;

public sealed class ComponentTests
{
    private static readonly string Assets = AppContext.BaseDirectory;
    private static readonly string Runtime = Path.Combine(Assets, "component-sample-runtime");
    private static readonly string Component = Path.Combine(Assets, "component_sample.aot");

    private sealed class Host : IHost
    {
        public List<string> Printed { get; } = [];

        public Func<string, string> Reply { get; set; } = input => $"{input} and the host!";

        public void Print(string message) => Printed.Add(message);

        public string HostFunction(string input) => Reply(input);
    }

    private static SandboxOptions Options() => new()
    {
        ScratchSize = 100 << 20,
        // Room to load the component from memory.
        H2GPoolPages = 128,
        H2GQueueSize = 128,
    };

    private static (WasmSandbox Sandbox, ExampleComponent Component) Load(Host host, bool fromMemory = false)
    {
        var sandbox = new WasmSandbox(Runtime, Options());
        ExampleComponent.RegisterImports(sandbox, host);
        if (fromMemory)
        {
            sandbox.Load(File.ReadAllBytes(Component));
        }
        else
        {
            sandbox.Load(Component);
        }
        return (sandbox, new ExampleComponent(sandbox));
    }

    [Fact]
    public void CallsExportsAndImports()
    {
        var host = new Host();
        var (sandbox, component) = Load(host);
        using (sandbox)
        {
            Assert.Equal(3u, component.Adder.Add(1, 2));
            Assert.Equal("Hello from component and the host!", component.Adder.CallHost("Hello"));
            component.Adder.DoSomething(42);
            Assert.Equal(["42"], host.Printed);
        }
    }

    [Fact]
    public void LoadsFromMemory()
    {
        var (sandbox, component) = Load(new Host(), fromMemory: true);
        using (sandbox)
        {
            Assert.Equal(42u, component.Adder.Add(20, 22));
        }
    }

    [Fact]
    public void RejectsNegativeParameterCount()
    {
        using var sandbox = new WasmSandbox(Runtime, Options());
        var error = Assert.Throws<ArgumentOutOfRangeException>(
            () => sandbox.Register("negative", -1, _ => []));
        Assert.Equal("parameterCount", error.ParamName);
        Assert.Equal(-1, error.ActualValue);
    }

    [Fact]
    public void HostExceptionsBecomeInnerExceptions()
    {
        var failure = new InvalidDataException("host failure");
        var host = new Host { Reply = _ => throw failure };
        var (sandbox, component) = Load(host);
        using (sandbox)
        {
            var e = Assert.Throws<HyperlightException>(() => component.Adder.CallHost("Hello"));
            Assert.Same(failure, e.InnerException);
            Assert.Equal(HyperlightErrorKind.HostFunction, e.Kind);
            // The message reaches the guest, so it holds no host details.
            Assert.DoesNotContain("host failure", e.Message);
        }
    }

    [Fact]
    public void RestoreRecoversFromTrap()
    {
        var (sandbox, component) = Load(new Host());
        using (sandbox)
        using (var snapshot = sandbox.CreateSnapshot())
        {
#if DEBUG
            // Only the debug build of the sample traps on overflow.
            var trap = Assert.Throws<HyperlightException>(() => component.Adder.Add(uint.MaxValue, 1));
            Assert.Contains("add_overflow", trap.Message);
            Assert.Throws<HyperlightException>(() => component.Adder.Add(1, 1));
#endif
            sandbox.Restore(snapshot);
            Assert.Equal(7u, component.Adder.Add(3, 4));
        }
    }

    [Fact]
    public void RestoreResetsGuestState()
    {
        var (sandbox, component) = Load(new Host());
        using (sandbox)
        {
            Assert.Equal(1u, component.Adder.Increment());
            using var first = sandbox.CreateSnapshot();
            Assert.Equal(2u, component.Adder.Increment());
            using var second = sandbox.CreateSnapshot();
            Assert.Equal(3u, component.Adder.Increment());

            sandbox.Restore(first);
            Assert.Equal(2u, component.Adder.Increment());
            sandbox.Restore(second);
            Assert.Equal(3u, component.Adder.Increment());
            sandbox.Restore(first);
            Assert.Equal(2u, component.Adder.Increment());
        }
    }

    [Fact]
    public void RestoreAfterHostFailureResetsGuestState()
    {
        var host = new Host();
        var (sandbox, component) = Load(host);
        using (sandbox)
        using (var snapshot = sandbox.CreateSnapshot())
        {
            Assert.Equal(1u, component.Adder.Increment());
            host.Reply = _ => throw new InvalidOperationException();
            Assert.Throws<HyperlightException>(() => component.Adder.CallHost("Hello"));

            sandbox.Restore(snapshot);
            host.Reply = input => input;
            Assert.Equal("Hello from component", component.Adder.CallHost("Hello"));
            Assert.Equal(1u, component.Adder.Increment());
        }
    }

    [Fact]
    public void RepeatedSnapshotsAndRestores()
    {
        var (sandbox, component) = Load(new Host());
        using (sandbox)
        using (var snapshot = sandbox.CreateSnapshot())
        {
            for (var i = 0; i < 1000; i++)
            {
                Assert.Equal(1u, component.Adder.Increment());
                sandbox.CreateSnapshot().Dispose();
                sandbox.Restore(snapshot);
            }
        }
    }

    [Fact]
    public void RejectsReentrantUse()
    {
        var host = new Host();
        var (sandbox, component) = Load(host);
        using (sandbox)
        using (var snapshot = sandbox.CreateSnapshot())
        {
            Action[] reentries =
            [
                () => component.Adder.Add(1, 1),
                () => sandbox.Load(Component),
                () => sandbox.CreateSnapshot(),
                () => sandbox.Restore(snapshot),
                () => sandbox.CreateInterruptHandle(),
                () => sandbox.Register("late", 0, _ => []),
            ];
            foreach (var reenter in reentries)
            {
                host.Reply = _ =>
                {
                    reenter();
                    return "";
                };
                var e = Assert.Throws<HyperlightException>(() => component.Adder.CallHost("Hello"));
                Assert.IsType<InvalidOperationException>(e.InnerException);
                sandbox.Restore(snapshot);
            }
            Assert.Equal(3u, component.Adder.Add(1, 2));
        }
    }

    [Fact]
    public void CancellationAndInterrupts()
    {
        var (sandbox, component) = Load(new Host());
        using (sandbox)
        using (var handle = sandbox.CreateInterruptHandle())
        {
            Assert.False(handle.Kill());
            Assert.Equal(2u, component.Adder.Add(1, 1));

            using var cts = new CancellationTokenSource();
            cts.Cancel();
            var args = new[] { new byte[4], new byte[4] };
            Assert.Throws<OperationCanceledException>(
                () => sandbox.Call("component-sample:example/adder#add", args, cts.Token));
            using var live = new CancellationTokenSource();
            var result = sandbox.Call("component-sample:example/adder#add", args, live.Token);
            Assert.Equal(new byte[4], result);
        }
    }

    [Fact]
    public void CancellationInterruptsRunningGuest()
    {
        var host = new Host();
        var (sandbox, component) = Load(host);
        using (sandbox)
        using (var snapshot = sandbox.CreateSnapshot())
        using (var cts = new CancellationTokenSource())
        {
            host.Reply = input =>
            {
                cts.Cancel();
                return input;
            };
            var hello = Encoding.UTF8.GetBytes("Hello");
            byte[] arg = [.. BitConverter.GetBytes((uint)hello.Length), .. hello];
            Assert.Throws<OperationCanceledException>(
                () => sandbox.Call("component-sample:example/adder#call-host", [arg], cts.Token));

            sandbox.Restore(snapshot);
            Assert.Equal(3u, component.Adder.Add(1, 2));
        }
    }

    [Fact]
    public void DisposeFromHostFunctionTakesEffectAfterCall()
    {
        var host = new Host();
        var (sandbox, _) = Load(host);
        using var cts = new CancellationTokenSource();
        host.Reply = input =>
        {
            sandbox.Dispose();
            cts.Cancel();
            return input;
        };
        var hello = Encoding.UTF8.GetBytes("Hello");
        byte[] arg = [.. BitConverter.GetBytes((uint)hello.Length), .. hello];
        Assert.Throws<OperationCanceledException>(
            () => sandbox.Call("component-sample:example/adder#call-host", [arg], cts.Token));
        Assert.Throws<ObjectDisposedException>(() => sandbox.CreateSnapshot());
    }

    [Fact]
    public void ValidatesState()
    {
        var (sandbox, _) = Load(new Host());
        var (other, _) = Load(new Host());
        using (other)
        using (var foreign = other.CreateSnapshot())
        {
            Assert.Throws<ArgumentException>(() => sandbox.Restore(foreign));
            var late = Assert.Throws<HyperlightException>(() => sandbox.Register("late", 0, _ => []));
            Assert.Equal(HyperlightErrorKind.InvalidState, late.Kind);
            var missing = Assert.Throws<HyperlightException>(() => sandbox.Call("missing", []));
            Assert.Contains("missing", missing.Message);
            sandbox.Dispose();
            sandbox.Dispose();
            Assert.Throws<ObjectDisposedException>(() => sandbox.Call("missing", []));
        }

        using var empty = new WasmSandbox(Runtime, Options());
        var unloaded = Assert.Throws<HyperlightException>(() => empty.Call("x", []));
        Assert.Equal(HyperlightErrorKind.InvalidState, unloaded.Kind);
    }

    [Fact]
    public void ReportsMissingRuntime()
    {
        Assert.Throws<HyperlightException>(() => new WasmSandbox(Path.Combine(Assets, "no-such-runtime"), Options()));
    }

    [Fact]
    public async Task SurvivesGarbageCollection()
    {
        // GC.Collect in a host function runs while the guest call is active.
        var host = new Host();
        host.Reply = input =>
        {
            GC.Collect();
            return input;
        };
        var (sandbox, component) = Load(host);
        using (sandbox)
        {
            using var stop = new CancellationTokenSource();
            var churn = Task.Run(() =>
            {
                while (!stop.IsCancellationRequested)
                {
                    _ = new byte[64 * 1024];
                    GC.Collect(0);
                    // Back-to-back collections starve guest calls on hosts with few CPUs.
                    Thread.Sleep(1);
                }
            });
            for (var i = 0; i < 500; i++)
            {
                Assert.Equal((uint)(2 * i), component.Adder.Add((uint)i, (uint)i));
                Assert.Equal($"{i} from component", component.Adder.CallHost(i.ToString()));
            }
            stop.Cancel();
            await churn;
        }
    }
}

public sealed class SignalTests
{
    private static volatile bool _stop;

    /// <summary>
    /// The GC suspends a thread spinning in managed code with SIGRTMIN. With
    /// interrupt signal offset 0 the sandbox replaces that handler and this
    /// test hangs.
    /// </summary>
    [Fact]
    public async Task GcSuspendsSpinningThreadAfterSandboxLoads()
    {
        var assets = AppContext.BaseDirectory;
        using var sandbox = new WasmSandbox(
            Path.Combine(assets, "component-sample-runtime"),
            new SandboxOptions { ScratchSize = 100 << 20 });
        ExampleComponent.RegisterImports(sandbox, new NoHost());
        sandbox.Load(Path.Combine(assets, "component_sample.aot"));

        _stop = false;
        var spinner = new Thread(Spin) { IsBackground = true };
        spinner.Start();
        try
        {
            await Task.Run(() =>
            {
                for (var i = 0; i < 20; i++)
                {
                    GC.Collect();
                }
            }).WaitAsync(TimeSpan.FromSeconds(30));
        }
        finally
        {
            _stop = true;
        }
        spinner.Join();
    }

    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    private static void Spin()
    {
        // No calls or allocations, so the thread has no GC safe point.
        while (!_stop)
        {
        }
    }

    private sealed class NoHost : IHost
    {
        public void Print(string message) { }

        public string HostFunction(string input) => input;
    }
}
